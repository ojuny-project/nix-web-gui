use std::collections::BTreeMap;

use nix_web_gui_engine::api::{menu_json, page_json, record_json};
use nix_web_gui_engine::apply;
use nix_web_gui_engine::authoring;
use nix_web_gui_engine::catalog;
use nix_web_gui_engine::config::WebConfig;
use nix_web_gui_engine::flake;
use nix_web_gui_engine::git;
use nix_web_gui_engine::plugins;
use nix_web_gui_engine::preview;
use nix_web_gui_engine::render;
use nix_web_gui_engine::secureboot;
use nix_web_gui_engine::server_modules;
use nix_web_gui_engine::session::SettingsSession;
use nix_web_gui_engine::users;
use serde_json::{json, Value};

/// Dispatch one request and forward progress notifications to the caller.
pub fn handle_with_progress(
    session: &mut Option<SettingsSession>,
    request: &Value,
    progress: &mut dyn FnMut(Value),
) -> Value {
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = request.get("params").cloned().unwrap_or(Value::Null);

    let result: Result<Value, (i32, String)> = match method {
        "echo" => Ok(params),
        "session.open" => open_settings(session, &params),
        "session.close" => {
            *session = None;
            Ok(json!({ "closed": true }))
        }
        "session.reload" => with_settings(session, |settings| {
            settings.reload().map_err(|error| (-32013, error))?;
            Ok(json!({
                "root": settings.root,
                "menus": visible_menu_count(settings),
                "records": visible_record_count(settings),
                "staged": settings.staged().len(),
            }))
        }),
        "session.discard" => with_settings(session, |settings| {
            settings.discard().map_err(|error| (-32013, error))?;
            Ok(json!({
                "root": settings.root,
                "menus": visible_menu_count(settings),
                "records": visible_record_count(settings),
                "staged": 0,
            }))
        }),
        "session.state" => with_settings(session, |settings| {
            Ok(json!({
                "root": settings.root,
                "menus": visible_menu_count(settings),
                "records": visible_record_count(settings),
                "staged": settings.staged().len(),
            }))
        }),
        "scan" => {
            progress(progress_note("scan", "Scanning the configuration"));
            with_settings(session, |settings| {
                let menus = settings.menus_filtered(params.get("host").and_then(Value::as_str));
                progress(progress_note(
                    "scan",
                    format!("Scanned {} menus", menus.len()),
                ));
                for menu in &menus {
                    progress(progress_note("scan", menu.file.clone()));
                }
                Ok(json!({
                    "menus": menus.iter().map(|menu| menu_json(*menu)).collect::<Vec<_>>(),
                    "hosts": settings.hosts(),
                }))
            })
        }
        "page.list" => with_settings(session, |settings| {
            let menus = settings.menus_filtered(params.get("host").and_then(Value::as_str));
            Ok(json!({
                "pages": menus.iter().map(|menu| page_json(*menu)).collect::<Vec<_>>(),
                "hosts": settings.hosts(),
            }))
        }),
        "page.describe" => with_settings(session, |settings| {
            let file = string_param(&params, "file");
            let use_metadata = std::env::var_os("NIX_WEB_GUI_METADATA").is_some()
                && std::env::var_os("NIX_WEB_GUI_SKIP_METADATA").is_none();
            let controls = if use_metadata {
                settings.describe_page(&file)
            } else {
                settings.describe_page_local(&file)
            };
            controls
                .map(|controls| json!({ "controls": controls }))
                .map_err(|error| (-32011, error))
        }),
        "control.get" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            settings
                .record(&path)
                .map(|record| record_json(record))
                .ok_or_else(|| (-32011, format!("unknown option path: {path}")))
        }),
        "control.describe" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            settings.describe(&path).map_err(|error| (-32011, error))
        }),
        "control.set" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            let value = string_param(&params, "value");
            settings
                .set(&path, value)
                .map(|_| json!({ "staged": true }))
                .map_err(|error| (-32011, error))
        }),
        "control.setTyped" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            let record = settings
                .record(&path)
                .cloned()
                .ok_or_else(|| (-32011, format!("unknown option path: {path}")))?;
            let requested = string_param(&params, "widget");
            let widget = render::parse_widget(&requested)
                .unwrap_or_else(|| render::choose_widget(&record, None));
            let value = params.get("value").cloned().unwrap_or(Value::Null);
            let literal =
                render::serialize(&record, widget, &value).map_err(|error| (-32011, error))?;
            settings
                .set(&path, literal.clone())
                .map_err(|error| (-32011, error))?;
            let mut package_update: Option<(String, String)> = None;
            if let Some(kind) = catalog::kind_for_widget(&render::widget_name(widget)) {
                if let (Some(package_path), Some(selected)) =
                    (record.spec.package_option.as_deref(), value.as_str())
                {
                    if package_path != path {
                        if let Some(package) = catalog::package_for(kind, selected) {
                            if settings.set(package_path, package).is_ok() {
                                package_update =
                                    Some((package_path.to_string(), package.to_string()));
                            }
                        }
                    }
                }
            }
            let mut response = json!({ "staged": true, "value": literal });
            if let Some((package_path, package)) = package_update {
                response["packagePath"] = json!(package_path);
                response["packageValue"] = json!(package);
            }
            Ok(response)
        }),
        "control.reset" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            Ok(json!({ "staged": settings.reset(&path) }))
        }),
        "edits.preview" => with_settings(session, |settings| {
            let edits = settings.preview().map_err(|error| (-32012, error))?;
            Ok(json!({
                "edits": edits.iter().map(|edit| json!({
                    "file": edit.file,
                    "start": edit.start,
                    "end": edit.end,
                    "before": edit.before,
                    "after": edit.after,
                })).collect::<Vec<_>>()
            }))
        }),
        "edits.apply" => {
            progress(progress_note("save", "Saving staged changes"));
            with_settings(session, |settings| {
                settings
                    .apply_with_progress(|line| progress(progress_note("save", line)))
                    .map(|files| json!({ "files": files }))
                    .map_err(|error| (-32012, error))
            })
        }
        "option.add" => with_settings(session, |settings| {
            let file = string_param(&params, "file");
            let origin = string_param(&params, "origin");
            let path = string_param(&params, "path");
            let widget = params
                .get("widget")
                .and_then(Value::as_str)
                .unwrap_or("text");
            let label = string_param(&params, "label");
            let value = string_param(&params, "value");
            settings
                .add_option(&file, &origin, &path, widget, &label, &value)
                .map(|_| json!({ "added": true }))
                .map_err(|error| (-32012, error))
        }),
        "plugins.registry" => {
            with_settings(session, |settings| Ok(plugins::registry(&settings.root)))
        }
        "plugins.settings" => with_settings(session, |settings| {
            let id = string_param(&params, "id");
            plugins::settings(&settings.root, &id).map_err(|error| (-32012, error))
        }),
        "plugins.schema" => with_settings(session, |settings| {
            let id = string_param(&params, "id");
            plugins::schema(&settings.root, &id).map_err(|error| (-32012, error))
        }),
        "menu.providers" => {
            let top_level = params
                .get("topLevel")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            Ok(catalog::menu_providers(top_level))
        }
        "grid.metadata" => Ok(json!({
            "sizes": catalog::grid_sizes(),
            "profiles": catalog::grid_profiles(),
        })),
        "menu.fieldHelp" => {
            let name = string_param(&params, "name");
            Ok(catalog::menu_field_help(&name)
                .map(|help| json!(help))
                .unwrap_or(Value::Null))
        }
        "catalog.styles" => {
            let kind = string_param(&params, "kind");
            catalog::styles(&kind).map_err(|error| (-32012, error))
        }
        "secureboot.status" => {
            let configured = params
                .get("configured")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(secureboot::status(configured))
        }
        "secureboot.config" => Ok(json!({ "block": secureboot::config_block() })),
        "secureboot.writeConfig" => with_settings(session, |settings| {
            let file = string_param(&params, "file");
            let origin = string_param(&params, "origin");
            secureboot::apply_config(settings, &file, &origin)
                .map(|written| json!({ "written": written }))
                .map_err(|error| (-32012, error))
        }),
        "servermodules.list" => with_settings(session, |settings| {
            let options = server_modules_options(&params);
            let repo = params.get("repo").and_then(Value::as_str);
            server_modules::list(&settings.root, &options, repo).map_err(|failure| failure.rpc())
        }),
        "servermodules.show" => with_settings(session, |settings| {
            let options = server_modules_options(&params);
            let reference = string_param(&params, "ref");
            server_modules::show(&settings.root, &options, &reference)
                .map_err(|failure| failure.rpc())
        }),
        "servermodules.render" => with_settings(session, |settings| {
            let options = server_modules_options(&params);
            let reference = string_param(&params, "ref");
            let instance = params.get("instance").and_then(Value::as_str);
            server_modules::render(&settings.root, &options, &reference, instance)
                .map_err(|failure| failure.rpc())
        }),
        "servermodules.install" => with_settings(session, |settings| {
            let options = server_modules_options(&params);
            let reference = string_param(&params, "ref");
            let instance = params.get("instance").and_then(Value::as_str);
            let reinstall = params
                .get("reinstall")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let value =
                server_modules::install(&settings.root, &options, &reference, instance, reinstall)
                    .map_err(|failure| failure.rpc())?;
            settings.reload().map_err(|error| (-32013, error))?;
            Ok(value)
        }),
        "servermodules.ensure" => with_settings(session, |settings| {
            let options = server_modules_options(&params);
            let reference = string_param(&params, "ref");
            let value = server_modules::ensure(&settings.root, &options, &reference)
                .map_err(|failure| failure.rpc())?;
            settings.reload().map_err(|error| (-32013, error))?;
            Ok(value)
        }),
        "servermodules.reinstall" => with_settings(session, |settings| {
            let options = server_modules_options(&params);
            let reference = string_param(&params, "ref");
            let instance = params.get("instance").and_then(Value::as_str);
            let value = server_modules::reinstall(&settings.root, &options, &reference, instance)
                .map_err(|failure| failure.rpc())?;
            settings.reload().map_err(|error| (-32013, error))?;
            Ok(value)
        }),
        "servermodules.remove" => with_settings(session, |settings| {
            let options = server_modules_options(&params);
            let reference = string_param(&params, "ref");
            let instance = params.get("instance").and_then(Value::as_str);
            let force = params
                .get("force")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let value =
                server_modules::remove(&settings.root, &options, &reference, instance, force)
                    .map_err(|failure| failure.rpc())?;
            settings.reload().map_err(|error| (-32013, error))?;
            Ok(value)
        }),
        "servermodules.check" => with_settings(session, |settings| {
            let options = server_modules_options(&params);
            server_modules::check(&settings.root, &options).map_err(|failure| failure.rpc())
        }),
        "preview.list" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            preview::list(settings, &path).map_err(|error| (-32011, error))
        }),
        "preview.read" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            let option = params.get("option").and_then(Value::as_str);
            preview::read(settings, option, &path).map_err(|error| (-32011, error))
        }),
        "preview.upload" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            let name = string_param(&params, "name");
            let data = string_param(&params, "data");
            preview::upload(settings, &path, &name, &data).map_err(|error| (-32011, error))
        }),
        "preview.delete" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            let name = string_param(&params, "name");
            preview::delete(settings, &path, &name).map_err(|error| (-32011, error))
        }),
        "preview.icon" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            let name = string_param(&params, "name");
            preview::read_named(settings, &path, &name).map_err(|error| (-32011, error))
        }),
        "preview.copyIcon" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            let name = string_param(&params, "name");
            preview::copy_icon(settings, &path, &name).map_err(|error| (-32011, error))
        }),
        "preview.deleteIcon" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            let name = string_param(&params, "name");
            preview::delete_icon(settings, &path, &name).map_err(|error| (-32011, error))
        }),
        "users.hashPassword" => {
            let password = string_param(&params, "password");
            users::hash_password(&password)
                .map(|hash| json!({ "hash": hash }))
                .map_err(|error| (-32012, error))
        }
        "config.get" => {
            serde_json::to_value(WebConfig::load()).map_err(|error| (-32012, error.to_string()))
        }
        "config.set" => (|| {
            let config: WebConfig = serde_json::from_value(params.clone())
                .map_err(|error| (-32012, format!("invalid config: {error}")))?;
            config
                .save()
                .map(|_| json!({ "saved": true }))
                .map_err(|error| (-32012, error))
        })(),
        "config.remember" => (|| {
            let flake = string_param(&params, "flake");
            if flake.trim().is_empty() {
                return Err((-32010, "flake is required".to_string()));
            }
            let mut config = WebConfig::load();
            config.remember(flake.trim());
            config
                .save()
                .map(|_| json!({ "remembered": true }))
                .map_err(|error| (-32012, error))
        })(),
        "apply.run" => {
            progress(progress_note("apply", "Applying the change"));
            with_settings(session, |settings| {
                let path = string_param(&params, "path");
                let value = string_param(&params, "value");
                let record = settings
                    .record(&path)
                    .cloned()
                    .ok_or_else(|| (-32011, format!("unknown option path: {path}")))?;
                apply::run_apply(&settings.root, &record, &value, |line| {
                    progress(progress_note("apply", line));
                })
                .map(|_| json!({ "applied": true }))
                .map_err(|error| (-32012, error))
            })
        }
        "rebuild.command" => WebConfig::load()
            .terminal_rebuild_command()
            .map(|command| json!({ "command": command }))
            .map_err(|error| (-32012, error)),
        "rebuild.run" => with_settings(session, |settings| {
            let password = params.get("password").and_then(Value::as_str);
            apply::rebuild_streaming(&settings.root, password, |line| {
                progress(json!({
                    "method": "progress",
                    "params": { "job": "rebuild", "line": line },
                }));
            })
            .map(|output| json!({ "output": output }))
            .map_err(|error| (-32012, error))
        }),
        "git.status" => with_settings(session, |settings| {
            git::status(&settings.root)
                .and_then(|status| serde_json::to_value(status).map_err(|error| error.to_string()))
                .map_err(|error| (-32012, error))
        }),
        "git.diff" => with_settings(session, |settings| {
            git::diff(&settings.root)
                .map(|diff| json!({ "diff": diff }))
                .map_err(|error| (-32012, error))
        }),
        "git.fetch" => with_settings(session, |settings| {
            git::fetch(&settings.root)
                .map(|_| json!({ "fetched": true }))
                .map_err(|error| (-32012, error))
        }),
        "git.pull" => with_settings(session, |settings| {
            git::pull_ff_only(&settings.root)
                .map(|_| json!({ "pulled": true }))
                .map_err(|error| (-32012, error))
        }),
        "git.sync" => with_settings(session, |settings| {
            let message = string_param(&params, "message");
            git::sync(&settings.root, &message)
                .map(|_| json!({ "synced": true }))
                .map_err(|error| (-32012, error))
        }),
        "git.commit" => with_settings(session, |settings| {
            let message = string_param(&params, "message");
            git::commit(&settings.root, &message)
                .map(|commit| json!({ "commit": commit }))
                .map_err(|error| (-32012, error))
        }),
        "git.push" => with_settings(session, |settings| {
            git::push(&settings.root)
                .map(|upstream| json!({ "pushed": upstream }))
                .map_err(|error| (-32012, error))
        }),
        "flake.inputs" => with_settings(session, |settings| {
            flake::inputs(&settings.root, settings.declared_inputs())
                .map_err(|error| (-32012, error))
        }),
        "flake.input.addAll" => with_settings(session, |settings| {
            let declared = settings.declared_inputs().to_vec();
            let added =
                flake::add_all(&settings.root, &declared).map_err(|error| (-32012, error))?;
            settings.reload().map_err(|error| (-32013, error))?;
            Ok(json!({ "added": added }))
        }),
        "flake.input.upsert" => with_settings(session, |settings| {
            let name = string_param(&params, "name");
            let url = string_param(&params, "url");
            let is_flake = params.get("flake").and_then(Value::as_bool).unwrap_or(true);
            let submodules = params
                .get("submodules")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let lfs = params.get("lfs").and_then(Value::as_bool).unwrap_or(false);
            let follows: BTreeMap<String, String> = params
                .get("follows")
                .and_then(Value::as_object)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(|(key, value)| {
                            value.as_str().map(|value| (key.clone(), value.to_string()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let description = params
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string);
            flake::upsert(
                &settings.root,
                &name,
                &url,
                is_flake,
                submodules,
                lfs,
                follows,
                description,
            )
            .map_err(|error| (-32012, error))?;
            settings.reload().map_err(|error| (-32013, error))?;
            Ok(json!({ "saved": true }))
        }),
        "flake.input.delete" => with_settings(session, |settings| {
            let name = string_param(&params, "name");
            flake::delete(&settings.root, &name).map_err(|error| (-32012, error))?;
            settings.reload().map_err(|error| (-32013, error))?;
            Ok(json!({ "deleted": true }))
        }),
        "flake.channels" => Ok(json!(flake::channels())),
        "flake.suggest" => {
            let kind = string_param(&params, "kind");
            let forge = params
                .get("forge")
                .and_then(Value::as_str)
                .unwrap_or("github");
            let host = params.get("host").and_then(Value::as_str);
            let query = string_param(&params, "query");
            let owner = string_param(&params, "owner");
            let repo = string_param(&params, "repo");
            let branch = string_param(&params, "branch");
            flake::suggest(flake::Suggest {
                kind: &kind,
                forge,
                host,
                query: &query,
                owner: &owner,
                repo: &repo,
                branch: &branch,
            })
            .map(|items| json!(items))
            .map_err(|error| (-32012, error))
        }
        "flake.update.check" => with_settings(session, |settings| {
            let names: Vec<String> = params
                .get("names")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            flake::check_updates_with(&settings.root, &names, |name, status, error| {
                let detail = match (status, error) {
                    (_, Some(error)) => error.to_string(),
                    (Some(status), _) => format!("{:?}", status.state).to_lowercase(),
                    _ => "checked".to_string(),
                };
                progress(json!({
                    "method": "progress",
                    "params": { "job": "update", "line": format!("{name}: {detail}") },
                }));
            })
            .map_err(|error| (-32012, error))
        }),
        "flake.update" => with_settings(session, |settings| {
            let names: Vec<String> = params
                .get("names")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let updated = flake::update(&settings.root, &names).map_err(|error| (-32012, error))?;
            settings.reload().map_err(|error| (-32013, error))?;
            Ok(json!({ "updated": updated }))
        }),
        "file.templates" => with_settings(session, |settings| {
            Ok(authoring::templates_json(&settings.root))
        }),
        "mounts.candidates" => Ok(nix_web_gui_engine::mounts::candidates()),
        "mounts.mkfs" => {
            let fs_type = string_param(&params, "fsType");
            let device = string_param(&params, "device");
            nix_web_gui_engine::mounts::mkfs_command(&fs_type, &device)
                .map(|command| json!({ "command": command }))
                .ok_or_else(|| (-32012, format!("unknown filesystem: {fs_type}")))
        }
        "mounts.rows" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            nix_web_gui_engine::mounts::rows(settings, &path).map_err(|error| (-32011, error))
        }),
        "mounts.save" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            let rows = params.get("rows").cloned().unwrap_or(Value::Null);
            nix_web_gui_engine::mounts::save(settings, &path, rows)
                .map_err(|error| (-32011, error))
        }),
        "mounts.migrate" => {
            let mountpoint = string_param(&params, "mountpoint");
            let device = string_param(&params, "device");
            let options = string_list(&params, "options");
            Ok(
                json!({
                    "command": nix_web_gui_engine::mounts::migrate_command(
                        &mountpoint,
                        &device,
                        &options,
                    ),
                }),
            )
        }
        "structure.add" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            let key = string_param(&params, "key");
            let mode = params.get("mode").and_then(|mode| {
                Some((
                    mode.get("width")?.as_u64()? as u32,
                    mode.get("height")?.as_u64()? as u32,
                    mode.get("refresh")?.as_f64()?,
                ))
            });
            let defaults: Vec<(String, String)> = params
                .get("defaults")
                .and_then(Value::as_object)
                .map(|values| {
                    values
                        .iter()
                        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
                        .collect()
                })
                .unwrap_or_default();
            settings
                .add_child(&path, &key, mode, &defaults)
                .map(|_| json!({ "added": true }))
                .map_err(|error| (-32012, error))
        }),
        "structure.remove" => with_settings(session, |settings| {
            let parent = string_param(&params, "parent");
            let child = string_param(&params, "child");
            settings
                .remove_child(&parent, &child)
                .map(|_| json!({ "removed": true }))
                .map_err(|error| (-32012, error))
        }),
        "structure.rename" => with_settings(session, |settings| {
            let parent = string_param(&params, "parent");
            let child = string_param(&params, "child");
            let key = string_param(&params, "key");
            settings
                .rename_child(&parent, &child, &key)
                .map(|_| json!({ "renamed": true }))
                .map_err(|error| (-32012, error))
        }),
        "structure.addField" => with_settings(session, |settings| {
            let parent = string_param(&params, "parent");
            let field = string_param(&params, "field");
            let literal = string_param(&params, "literal");
            settings
                .add_field(&parent, &field, &literal)
                .map(|_| json!({ "added": true }))
                .map_err(|error| (-32012, error))
        }),
        "structure.move" => with_settings(session, |settings| {
            let parent = string_param(&params, "parent");
            let child = string_param(&params, "child");
            let offset = params.get("offset").and_then(Value::as_i64).unwrap_or(0) as isize;
            settings
                .move_child(&parent, &child, offset)
                .map(|_| json!({ "moved": true }))
                .map_err(|error| (-32012, error))
        }),
        "monitor.detect" => Ok(nix_web_gui_engine::structure::detect_monitors()),
        "insert.apply" => with_settings(session, |settings| {
            let file = string_param(&params, "file");
            let name = string_param(&params, "name");
            let offset = params
                .get("offset")
                .and_then(Value::as_u64)
                .map(|value| value as usize);
            let placeholders: Vec<(String, String)> = params
                .get("placeholders")
                .and_then(Value::as_object)
                .map(|values| {
                    values
                        .iter()
                        .map(|(key, value)| {
                            (key.clone(), value.as_str().unwrap_or_default().to_string())
                        })
                        .collect()
                })
                .unwrap_or_default();
            settings
                .insert_snippet(&file, &name, offset, &placeholders)
                .map(|_| json!({ "inserted": true }))
                .map_err(|error| (-32012, error))
        }),
        "file.add" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            let kind = params
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("nixos");
            let module_name = string_param(&params, "moduleName");
            let placeholders: Vec<(String, String)> = params
                .get("placeholders")
                .and_then(Value::as_object)
                .map(|values| {
                    values
                        .iter()
                        .map(|(key, value)| {
                            (key.clone(), value.as_str().unwrap_or_default().to_string())
                        })
                        .collect()
                })
                .unwrap_or_default();

            let template_ref = params.get("template");
            let uploaded = params.get("content").and_then(Value::as_str);
            let body = if let Some(content) = uploaded {
                content.to_string()
            } else if let Some(index) = template_ref.and_then(Value::as_u64) {
                let templates = authoring::load_templates(&settings.root);
                let template = templates
                    .get(index as usize)
                    .ok_or_else(|| (-32011, "unknown template".to_string()))?;
                authoring::render_template(template, &placeholders)
            } else {
                let displayname = std::path::Path::new(&path)
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "New menu".to_string());
                authoring::template_for(
                    &displayname,
                    kind,
                    &module_name,
                    std::path::Path::new(&path),
                )
            };

            let written = authoring::write_new(&settings.root, &path, &body)
                .map_err(|error| (-32012, error))?;
            settings.reload().map_err(|error| (-32013, error))?;
            let flake = std::path::Path::new(&settings.root).join("flake.nix");
            let reminder = if flake.is_file() {
                std::fs::read_to_string(&flake)
                    .map(|text| !text.contains("import-tree"))
                    .unwrap_or(false)
            } else {
                false
            };
            Ok(json!({
                "path": written.display().to_string(),
                "reminder": if reminder { "Add the module to the flake imports" } else { "" },
            }))
        }),
        "file.read" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            authoring::read_source(&settings.root, &path)
                .map(|text| json!({ "text": text }))
                .map_err(|error| (-32012, error))
        }),
        "file.write" => with_settings(session, |settings| {
            let path = string_param(&params, "path");
            let text = string_param(&params, "text");
            authoring::write_source(&settings.root, &path, &text)
                .map_err(|error| (-32012, error))?;
            settings.reload().map_err(|error| (-32013, error))?;
            Ok(json!({ "saved": true }))
        }),
        other => Err((-32601, format!("unknown method: {other}"))),
    };

    match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message },
        }),
    }
}

fn open_settings(
    session: &mut Option<SettingsSession>,
    params: &Value,
) -> Result<Value, (i32, String)> {
    let root = string_param(params, "root");
    if root.is_empty() {
        return Err((-32010, "root is required".to_string()));
    }
    let settings = SettingsSession::open(root).map_err(|error| (-32010, error))?;
    let menus = visible_menu_count(&settings);
    let records = visible_record_count(&settings);
    *session = Some(settings);
    Ok(json!({
        "apiVersion": nix_web_gui_engine::API_VERSION,
        "menus": menus,
        "records": records,
    }))
}

fn with_settings<F>(
    session: &mut Option<SettingsSession>,
    handler: F,
) -> Result<Value, (i32, String)>
where
    F: FnOnce(&mut SettingsSession) -> Result<Value, (i32, String)>,
{
    let settings = session
        .as_mut()
        .ok_or_else(|| (-32000, "no open session".to_string()))?;
    handler(settings)
}

fn visible_menu_count(settings: &SettingsSession) -> usize {
    settings.menus().iter().filter(|menu| menu.has_menu).count()
}

fn visible_record_count(settings: &SettingsSession) -> usize {
    settings
        .menus()
        .iter()
        .filter(|menu| menu.has_menu)
        .map(|menu| menu.records.len())
        .sum()
}

fn server_modules_options(params: &Value) -> server_modules::Options {
    server_modules::Options::new(
        params.get("command").and_then(Value::as_str),
        params.get("manifestPath").and_then(Value::as_str),
    )
}

fn string_param(params: &Value, name: &str) -> String {
    params
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn string_list(params: &Value, name: &str) -> Vec<String> {
    params
        .get(name)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn progress_note(job: &str, line: impl Into<String>) -> Value {
    let line = line.into();
    json!({
        "method": "progress",
        "params": { "job": job, "line": line },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // INVENTORY: rpc.26.1
    // INVENTORY: rpc.26.2
    #[test]
    fn progress_note_uses_the_worker_envelope() {
        let note = progress_note("scan", "Scanned 2 menus");
        assert_eq!(note["method"], "progress");
        assert_eq!(note["params"]["job"], "scan");
        assert_eq!(note["params"]["line"], "Scanned 2 menus");
        assert!(note.get("id").is_none());
    }

    use std::path::{Path, PathBuf};

    fn root(label: &str, body: &str) -> (PathBuf, Option<SettingsSession>) {
        let root = std::env::temp_dir().join(format!(
            "nix-web-gui-rpc-authoring-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(root.join("modules")).unwrap();
        std::fs::write(
            root.join("modules/system.nix"),
            format!(
                "/* @menu displayname = \"Test\"; */\n{{ ... }}: {{\n/* @option widget = \"text\"; */\n{body}\n}}\n"
            ),
        )
        .unwrap();
        std::fs::write(root.join("flake.nix"), "{ outputs = { self }: { }; }\n").unwrap();
        let session = SettingsSession::open(root.to_str().unwrap()).unwrap();
        (root, Some(session))
    }

    fn call(session: &mut Option<SettingsSession>, method: &str, params: Value) -> Value {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        handle_with_progress(session, &request, &mut |_| {})
    }

    fn file(root: &Path) -> String {
        root.join("modules/system.nix").display().to_string()
    }

    // INVENTORY: authoring.3.1
    // INVENTORY: authoring.3.2
    // INVENTORY: rpc.23.6
    #[test]
    fn file_add_writes_a_module_and_reminds_about_imports() {
        let (root, mut session) = root("add", "  networking.hostName = \"vm\";");
        let response = call(
            &mut session,
            "file.add",
            json!({"path": "modules/new.nix", "kind": "nixos"}),
        );
        assert!(response.get("error").is_none(), "{response}");
        let written = root.join("modules/new.nix");
        assert!(written.is_file());
        assert!(std::fs::read_to_string(&written)
            .unwrap()
            .contains("/* @menu"));
        assert!(!response["result"]["reminder"].as_str().unwrap().is_empty());
        let pages = call(&mut session, "page.list", json!({}));
        assert!(pages["result"]["pages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|page| page["title"] == "new"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.3.3
    #[test]
    fn file_add_skips_the_reminder_with_import_tree() {
        let (root, mut session) = root("import-tree", "  networking.hostName = \"vm\";");
        std::fs::write(
            root.join("flake.nix"),
            "{ inputs.import-tree.url = \"github:denful/import-tree\"; outputs = { self }: { }; }\n",
        )
        .unwrap();
        let response = call(
            &mut session,
            "file.add",
            json!({"path": "modules/new.nix", "kind": "nixos"}),
        );
        assert_eq!(response["result"]["reminder"], "");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.3.4
    // INVENTORY: rpc.23.3
    #[test]
    fn file_add_keeps_supplied_content_verbatim() {
        let (root, mut session) = root("content", "  networking.hostName = \"vm\";");
        call(
            &mut session,
            "file.add",
            json!({"path": "modules/new.nix", "content": "{ /* UPLOAD */ }"}),
        );
        assert_eq!(
            std::fs::read_to_string(root.join("modules/new.nix")).unwrap(),
            "{ /* UPLOAD */ }"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.3.5
    // INVENTORY: rpc.23.4
    #[test]
    fn file_add_rejects_an_unknown_template() {
        let (root, mut session) = root("template", "  networking.hostName = \"vm\";");
        let response = call(
            &mut session,
            "file.add",
            json!({"path": "modules/new.nix", "template": 9}),
        );
        assert_eq!(response["error"]["code"], -32011);
        assert_eq!(response["error"]["message"], "unknown template");
        assert!(!root.join("modules/new.nix").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.3.6
    #[test]
    fn file_add_rejects_an_outside_path() {
        let (root, mut session) = root("outside", "  networking.hostName = \"vm\";");
        let response = call(
            &mut session,
            "file.add",
            json!({"path": "/etc/nixos/evil.nix", "content": "{ }"}),
        );
        assert!(response.get("error").is_some());
        assert!(!Path::new("/etc/nixos/evil.nix").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.3.7
    // INVENTORY: rpc.23.5
    #[test]
    fn file_add_refuses_to_overwrite() {
        let (root, mut session) = root("overwrite", "  networking.hostName = \"vm\";");
        let original = std::fs::read_to_string(file(&root)).unwrap();
        let response = call(
            &mut session,
            "file.add",
            json!({"path": "modules/system.nix", "content": "{ }"}),
        );
        assert!(response.get("error").is_some());
        assert_eq!(std::fs::read_to_string(file(&root)).unwrap(), original);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.5.2
    // INVENTORY: rpc.23.8
    #[test]
    fn file_write_is_visible_without_another_reload() {
        let (root, mut session) = root("write-visible", "  networking.hostName = \"before\";");
        let text = "/* @menu displayname = \"Test\"; */\n{ ... }: {\n  /* @option widget = \"text\"; */\n  networking.hostName = \"after\";\n}\n";
        call(
            &mut session,
            "file.write",
            json!({"path": file(&root), "text": text}),
        );
        let response = call(
            &mut session,
            "control.get",
            json!({"path": "networking.hostName"}),
        );
        assert_eq!(response["result"]["value"], "\"after\"");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.7.1
    // INVENTORY: rpc.9.1
    // INVENTORY: rpc.9.7
    #[test]
    fn option_add_writes_the_option_block() {
        let (root, mut session) = root("option", "  networking.hostName = \"vm\";");
        let response = call(
            &mut session,
            "option.add",
            json!({"file": file(&root), "path": "services.foo.enable", "widget": "switch", "label": "Foo"}),
        );
        assert!(response.get("error").is_none(), "{response}");
        let text = std::fs::read_to_string(file(&root)).unwrap();
        assert!(text.contains("widget = \"switch\";"), "{text}");
        assert!(text.contains("label = \"Foo\";"), "{text}");
        assert!(text.contains("services.foo.enable ="), "{text}");
        assert!(
            text.find("@option").unwrap() < text.find("services.foo.enable =").unwrap(),
            "{text}"
        );
        let described = call(
            &mut session,
            "control.get",
            json!({"path": "services.foo.enable"}),
        );
        assert_eq!(described["result"]["path"], "services.foo.enable");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.7.2
    // INVENTORY: rpc.9.3
    #[test]
    fn option_add_omits_an_empty_label() {
        let (root, mut session) = root("option-label", "  networking.hostName = \"vm\";");
        call(
            &mut session,
            "option.add",
            json!({"file": file(&root), "path": "services.foo.enable", "widget": "switch", "label": ""}),
        );
        let text = std::fs::read_to_string(file(&root)).unwrap();
        assert!(text.contains("widget = \"switch\";"), "{text}");
        assert!(!text.contains("label = \"\";"), "{text}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.7.3
    // INVENTORY: rpc.9.2
    #[test]
    fn option_add_rejects_an_unknown_widget() {
        let (root, mut session) = root("option-widget", "  networking.hostName = \"vm\";");
        let original = std::fs::read_to_string(file(&root)).unwrap();
        let response = call(
            &mut session,
            "option.add",
            json!({"file": file(&root), "path": "services.foo.enable", "widget": "nope"}),
        );
        assert_eq!(response["error"]["code"], -32012);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown widget"));
        assert_eq!(std::fs::read_to_string(file(&root)).unwrap(), original);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.7.4
    #[test]
    fn option_add_rejects_an_outside_file() {
        let (root, mut session) = root("option-outside", "  networking.hostName = \"vm\";");
        let response = call(
            &mut session,
            "option.add",
            json!({"file": "/etc/nixos/configuration.nix", "path": "services.foo.enable", "widget": "switch"}),
        );
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("outside the configuration root"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.7.5
    // INVENTORY: authoring.7.6
    #[test]
    fn option_add_uses_the_initial_literal_and_full_path() {
        let (root, mut session) = root("option-value", "  networking.hostName = \"vm\";");
        call(
            &mut session,
            "option.add",
            json!({"file": file(&root), "path": "services.foo.bar", "widget": "switch"}),
        );
        let text = std::fs::read_to_string(file(&root)).unwrap();
        assert!(text.contains("services.foo.bar = false;"), "{text}");
        assert!(!text.contains("\n  bar ="), "{text}");
        let _ = std::fs::remove_dir_all(root);
    }

    fn insert_root(
        label: &str,
        snippet: &str,
        markers: &str,
    ) -> (PathBuf, Option<SettingsSession>) {
        let body = format!(
            "  /* @snippet\n     name = \"add\";\n     snippet = ''\n{snippet}\n     '';\n  */\n{markers}"
        );
        root(label, &body)
    }

    // INVENTORY: authoring.8.1
    // INVENTORY: authoring.8.6
    // INVENTORY: rpc.9.4
    #[test]
    fn insert_applies_the_rendered_snippet() {
        let (root, mut session) = insert_root(
            "insert",
            "       # @option widget = \"text\";\n       demo.added = \"%%module%%\";",
            "  /* @insert\n     name = \"add\";\n  */\n  networking.hostName = \"vm\";",
        );
        let response = call(
            &mut session,
            "insert.apply",
            json!({"file": file(&root), "name": "add", "placeholders": {"module": "foo"}}),
        );
        assert!(response.get("error").is_none(), "{response}");
        let text = std::fs::read_to_string(file(&root)).unwrap();
        assert!(text.contains("demo.added = \"foo\";"), "{text}");

        let described = call(&mut session, "page.describe", json!({"file": file(&root)}));
        assert!(described["result"]["controls"]
            .as_array()
            .unwrap()
            .iter()
            .any(|record| record["path"] == "demo.added"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.8.2
    #[test]
    fn insert_uses_the_requested_offset() {
        let (root, mut session) = insert_root(
            "insert-offset",
            "       demo.second = true;",
            "  /* @insert\n     name = \"add\";\n  */\n  networking.hostName = \"vm\";\n  /* @insert\n     name = \"add\";\n  */\n  networking.domain = \"x\";",
        );
        let text = std::fs::read_to_string(file(&root)).unwrap();
        let first = text.find("/* @insert").unwrap();
        let second = text[first + 1..].find("/* @insert").unwrap() + first + 1;
        let offset = text[..second].rfind('\n').map(|index| index + 1).unwrap();
        call(
            &mut session,
            "insert.apply",
            json!({"file": file(&root), "name": "add", "offset": offset as u64}),
        );
        let saved = std::fs::read_to_string(file(&root)).unwrap();
        assert!(saved.matches("demo.second = true;").count() >= 1, "{saved}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.8.3
    // INVENTORY: rpc.9.5
    #[test]
    fn insert_rejects_an_unknown_marker() {
        let (root, mut session) = insert_root(
            "insert-marker",
            "       demo.one = true;",
            "  /* @insert\n     name = \"add\";\n  */",
        );
        let response = call(
            &mut session,
            "insert.apply",
            json!({"file": file(&root), "name": "nope"}),
        );
        assert_eq!(response["error"]["code"], -32012);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown insert marker"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.8.4
    // INVENTORY: rpc.9.6
    #[test]
    fn insert_rejects_a_marker_without_a_snippet() {
        let (root, mut session) = root(
            "insert-snippet",
            "  /* @insert\n     name = \"orphan\";\n  */\n  networking.hostName = \"vm\";",
        );
        let response = call(
            &mut session,
            "insert.apply",
            json!({"file": file(&root), "name": "orphan"}),
        );
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown snippet"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: authoring.8.5
    #[test]
    fn insert_rejects_an_outside_file() {
        let (root, mut session) = insert_root(
            "insert-outside",
            "       demo.one = true;",
            "  /* @insert\n     name = \"add\";\n  */",
        );
        let response = call(
            &mut session,
            "insert.apply",
            json!({"file": "/etc/nixos/configuration.nix", "name": "add"}),
        );
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("outside the configuration root"));
        let _ = std::fs::remove_dir_all(root);
    }

    fn server_modules_fixture() -> (String, String) {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/fixtures/server-modules");
        (
            root.join("inputs.json").display().to_string(),
            root.join("bin/server-modules").display().to_string(),
        )
    }

    fn server_modules_params() -> Value {
        let (manifest_path, command) = server_modules_fixture();
        json!({ "manifestPath": manifest_path, "command": command })
    }

    fn server_modules_root(label: &str) -> (PathBuf, Option<SettingsSession>) {
        session_with(
            label,
            &[
                ("flake.nix", "{ outputs = { self }: { }; }\n"),
                (
                    "modules/00-modules/server-nextcloud.nix",
                    "# @server-module repo=ojuny-server-modules input=ojuny-server-modules id=nextcloud rev=abcdef12 backendVersion=1\n\n{ inputs, ... }: {\n  ojuny.nextcloud.enable = true;\n}\n",
                ),
                (
                    "modules/00-modules/server-miniflux.nix",
                    "# @server-module repo=ojuny-server-modules input=ojuny-server-modules id=miniflux rev=abcdef12 backendVersion=2\n\n{ inputs, ... }: {\n  ojuny.miniflux.enable = false;\n}\n",
                ),
                (
                    "modules/00-modules/00-page.nix",
                    "{ ... }: {\n  ojuny.page.note = \"not a server module\";\n}\n",
                ),
            ],
        )
    }

    // INVENTORY: rpc.servermodules.1
    #[test]
    fn servermodules_methods_return_the_cli_json() {
        let (root, mut session) = server_modules_root("server-modules-methods");
        let mut params = server_modules_params();

        let list = call(&mut session, "servermodules.list", params.clone());
        assert!(list.get("error").is_none(), "{list}");
        assert_eq!(list["result"]["available"], true);
        assert_eq!(list["result"]["serverHost"], "home.example.test");
        let listed_modules = list["result"]["modules"].as_array().unwrap();
        assert!(listed_modules.len() >= 6);
        let listed_nextcloud = listed_modules
            .iter()
            .find(|module| module["id"] == "nextcloud")
            .unwrap();
        assert_eq!(listed_nextcloud["services"][0]["hostName"], "cloud");
        assert_eq!(listed_nextcloud["services"][0]["expose"], "proxy");
        assert_eq!(listed_nextcloud["services"][0]["authentication"], "integrated");
        let installed_pages = list["result"]["installedPages"].as_array().unwrap();
        assert_eq!(installed_pages.len(), 2);
        assert!(!installed_pages.iter().any(|page| page["name"] == "00-page"));

        params["ref"] = json!("ojuny-server-modules:nextcloud");
        let show = call(&mut session, "servermodules.show", params.clone());
        assert!(show.get("error").is_none(), "{show}");
        assert!(show["result"]["source"]
            .as_str()
            .unwrap()
            .contains("@server-module"));
        assert_eq!(show["result"]["services"][0]["hostName"], "cloud");
        assert_eq!(show["result"]["services"][0]["authentication"], "integrated");

        let render = call(&mut session, "servermodules.render", params.clone());
        assert!(render.get("error").is_none(), "{render}");
        assert!(render["result"]["content"]
            .as_str()
            .unwrap()
            .contains("server-nextcloud"));
        let controls = render["result"]["controls"].as_array().unwrap();
        assert_eq!(controls.len(), 1, "{render}");
        assert_eq!(controls[0]["readonly"], true);
        assert_eq!(controls[0]["value"], "false");
        assert_eq!(controls[0]["widget"], "switch");

        let mut reusable = server_modules_params();
        reusable["ref"] = json!("ojuny-server-modules:nginx");
        reusable["instance"] = json!("docs");
        let nginx = call(&mut session, "servermodules.render", reusable);
        assert!(nginx.get("error").is_none(), "{nginx}");
        let controls = nginx["result"]["controls"].as_array().unwrap();
        assert_eq!(controls.len(), 1, "{nginx}");
        assert_eq!(controls[0]["readonly"], true);
        assert_eq!(controls[0]["value"], "false");
        assert!(controls[0]["path"]
            .as_str()
            .unwrap()
            .ends_with("ojuny.nginx.enable"));

        params["ref"] = json!("ojuny-server-modules:media");
        let meta = call(&mut session, "servermodules.show", params.clone());
        assert_eq!(meta["result"]["members"].as_array().unwrap().len(), 2);
        assert_eq!(meta["result"]["memberSources"].as_array().unwrap().len(), 2);
        let rendered = call(&mut session, "servermodules.render", params.clone());
        let pages = rendered["result"]["pages"].as_array().unwrap();
        assert_eq!(pages.len(), 2);
        for page in pages {
            let controls = page["controls"].as_array().unwrap();
            assert_eq!(controls.len(), 1, "{page}");
            assert_eq!(controls[0]["readonly"], true);
            assert_eq!(controls[0]["value"], "false");
            assert_eq!(controls[0]["widget"], "switch");
        }

        let check = call(&mut session, "servermodules.check", server_modules_params());
        assert!(check.get("error").is_none(), "{check}");
        assert_eq!(check["result"]["exitCode"], 1);
        assert_eq!(check["result"]["reports"].as_array().unwrap().len(), 2);

        let mut action = server_modules_params();
        action["ref"] = json!("ojuny-server-modules:nginx");
        action["instance"] = json!("docs");
        let install = call(&mut session, "servermodules.install", action);
        assert!(install.get("error").is_none(), "{install}");
        assert!(install["result"]["output"]
            .as_str()
            .unwrap()
            .contains("server-nginx_docs.nix"));

        let mut action = server_modules_params();
        action["ref"] = json!("ojuny-server-modules:media");
        let ensure = call(&mut session, "servermodules.ensure", action);
        assert!(ensure.get("error").is_none(), "{ensure}");

        let mut action = server_modules_params();
        action["ref"] = json!("ojuny-server-modules:miniflux");
        let reinstall = call(&mut session, "servermodules.reinstall", action);
        assert!(reinstall.get("error").is_none(), "{reinstall}");

        let mut action = server_modules_params();
        action["ref"] = json!("ojuny-server-modules:miniflux");
        action["force"] = json!(true);
        let remove = call(&mut session, "servermodules.remove", action);
        assert!(remove.get("error").is_none(), "{remove}");
        assert!(remove["result"]["output"]
            .as_str()
            .unwrap()
            .contains("removed modules/00-modules/server-miniflux.nix"));

        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.servermodules.2
    #[test]
    fn servermodules_list_reports_a_missing_cli_as_a_warning_state() {
        let (root, mut session) = server_modules_root("server-modules-missing");
        let response = call(
            &mut session,
            "servermodules.list",
            json!({
                "manifestPath": server_modules_fixture().0,
                "command": "nix-web-gui-definitely-missing-server-modules",
            }),
        );
        assert!(response.get("error").is_none(), "{response}");
        assert_eq!(response["result"]["available"], false);
        assert_eq!(response["result"]["error"]["kind"], "missingCli");
        let pages = response["result"]["installedPages"].as_array().unwrap();
        assert_eq!(pages.len(), 2);
        assert!(!pages.iter().any(|page| page["name"] == "00-page"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.servermodules.3
    #[test]
    fn servermodules_keeps_the_cli_error_message_unchanged() {
        let (root, mut session) = server_modules_root("server-modules-error");
        let mut params = server_modules_params();
        params["ref"] = json!("ojuny-server-modules:failing");
        let response = call(&mut session, "servermodules.install", params);
        assert_eq!(response["error"]["code"], -32021);
        assert_eq!(response["error"]["message"], "module is broken");
        let _ = std::fs::remove_dir_all(root);
    }

    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct EnvVar {
        key: &'static str,
        old: Option<OsString>,
    }

    impl EnvVar {
        fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
            let old = std::env::var_os(key);
            std::env::set_var(key, value);
            Self { key, old }
        }
    }

    impl Drop for EnvVar {
        fn drop(&mut self) {
            match &self.old {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }

    fn fresh(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nix-web-gui-rpc-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn menu(body: &str) -> String {
        format!(
            "/* @menu displayname = \"Test\"; */\n{{ ... }}: {{\n/* @option widget = \"text\"; */\n{body}\n}}\n"
        )
    }

    fn session_with(label: &str, files: &[(&str, &str)]) -> (PathBuf, Option<SettingsSession>) {
        let dir = fresh(label);
        for (path, body) in files {
            let full = dir.join(path);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(full, body).unwrap();
        }
        let session = SettingsSession::open(dir.to_str().unwrap()).unwrap();
        (dir, Some(session))
    }

    fn call_with_progress(
        session: &mut Option<SettingsSession>,
        method: &str,
        params: Value,
    ) -> (Value, Vec<Value>) {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut notes = Vec::new();
        let response = handle_with_progress(session, &request, &mut |note| notes.push(note));
        (response, notes)
    }

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
        path
    }

    fn dendritic_root(label: &str) -> (PathBuf, Option<SettingsSession>) {
        let alpha = "/* @menu displayname = \"Alpha\"; */\n{\n  flake.modules.nixos.alpha = { ... }: {\n    /* @option widget = \"text\"; */\n    networking.hostName = \"alpha\";\n  };\n}\n";
        let beta = "/* @menu displayname = \"Beta\"; */\n{\n  flake.modules.nixos.beta = { ... }: {\n    /* @option widget = \"text\"; */\n    networking.domain = \"beta\";\n  };\n}\n";
        let hosts = "{\n  flake.nixosConfigurations.alpha = { imports = [ flake.modules.nixos.alpha ]; };\n  flake.nixosConfigurations.beta = { imports = [ flake.modules.nixos.beta ]; };\n}\n";
        session_with(
            label,
            &[
                ("modules/alpha.nix", alpha),
                ("modules/beta.nix", beta),
                ("modules/hosts.nix", hosts),
            ],
        )
    }

    // INVENTORY: rpc.2.1
    #[test]
    fn session_open_requires_a_non_empty_root() {
        let mut session = None;
        let response = call(&mut session, "session.open", json!({"root": ""}));
        assert_eq!(response["error"]["code"], -32010);
        assert_eq!(response["error"]["message"], "root is required");
    }

    // INVENTORY: rpc.2.2
    #[test]
    fn session_open_returns_api_version_menus_and_records() {
        let (root, mut session) = root("open", "  networking.hostName = \"vm\";");
        let response = call(
            &mut session,
            "session.open",
            json!({"root": root.display().to_string()}),
        );
        assert_eq!(response["result"]["apiVersion"], 1);
        assert!(response["result"]["menus"].as_u64().unwrap() >= 1);
        assert!(response["result"]["records"].as_u64().unwrap() >= 1);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.2.3
    #[test]
    fn session_close_clears_the_session() {
        let (root, mut session) = root("close", "  networking.hostName = \"vm\";");
        let closed = call(&mut session, "session.close", json!({}));
        assert_eq!(closed["result"]["closed"], true);
        let response = call(&mut session, "page.list", json!({}));
        assert_eq!(response["error"]["code"], -32000);
        assert_eq!(response["error"]["message"], "no open session");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.2.4
    #[test]
    fn session_reload_keeps_staged_edits_and_reports_counts() {
        let (root, mut session) = root("reload", "  networking.hostName = \"vm\";");
        call(
            &mut session,
            "control.set",
            json!({"path": "networking.hostName", "value": "\"other\""}),
        );
        let response = call(&mut session, "session.reload", json!({}));
        assert_eq!(response["result"]["root"], root.display().to_string());
        assert!(response["result"]["menus"].as_u64().unwrap() >= 1);
        assert!(response["result"]["records"].as_u64().unwrap() >= 1);
        assert_eq!(response["result"]["staged"], 1);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.2.5
    #[test]
    fn session_discard_clears_every_staged_value() {
        let (root, mut session) = root("discard", "  networking.hostName = \"vm\";");
        call(
            &mut session,
            "control.set",
            json!({"path": "networking.hostName", "value": "\"other\""}),
        );
        let response = call(&mut session, "session.discard", json!({}));
        assert_eq!(response["result"]["staged"], 0);
        let state = call(&mut session, "session.state", json!({}));
        assert_eq!(state["result"]["staged"], 0);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.2.6
    #[test]
    fn session_state_returns_the_cached_scan_without_rescanning() {
        let (root, mut session) = root("state", "  networking.hostName = \"vm\";");
        let before = call(&mut session, "session.state", json!({}));
        let records = before["result"]["records"].as_u64().unwrap();
        std::fs::write(
            root.join("modules/system.nix"),
            menu("  networking.hostName = \"vm\";\n  /* @option widget = \"text\"; */\n  networking.domain = \"example\";"),
        )
        .unwrap();
        let cached = call(&mut session, "session.state", json!({}));
        assert_eq!(cached["result"]["records"].as_u64().unwrap(), records);
        call(&mut session, "session.reload", json!({}));
        let reloaded = call(&mut session, "session.state", json!({}));
        assert!(reloaded["result"]["records"].as_u64().unwrap() > records);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.2.7
    #[test]
    fn opening_a_second_root_replaces_the_first_session() {
        let (first, mut session) = root("open-first", "  networking.hostName = \"one\";");
        let (second, _) = session_with(
            "open-second",
            &[(
                "modules/system.nix",
                &menu("  networking.hostName = \"two\";\n  /* @option widget = \"text\"; */\n  networking.domain = \"two\";"),
            )],
        );
        let opened = call(
            &mut session,
            "session.open",
            json!({"root": second.display().to_string()}),
        );
        assert!(opened.get("error").is_none(), "{opened}");
        let state = call(&mut session, "session.state", json!({}));
        assert_eq!(state["result"]["root"], second.display().to_string());
        assert_eq!(state["result"]["records"], 2);
        let _ = std::fs::remove_dir_all(first);
        let _ = std::fs::remove_dir_all(second);
    }

    // INVENTORY: rpc.3.1
    #[test]
    fn scan_emits_start_count_and_one_line_per_menu_file() {
        let (root, mut session) = root("scan-progress", "  networking.hostName = \"vm\";");
        let (response, notes) = call_with_progress(&mut session, "scan", json!({}));
        assert!(response.get("error").is_none(), "{response}");
        assert_eq!(notes[0]["params"]["line"], "Scanning the configuration");
        assert!(notes
            .iter()
            .any(|note| note["params"]["line"] == "Scanned 1 menus"));
        let menu_lines = notes
            .iter()
            .filter(|note| {
                note["params"]["job"] == "scan"
                    && note["params"]["line"]
                        .as_str()
                        .unwrap()
                        .ends_with("system.nix")
            })
            .count();
        assert_eq!(menu_lines, 1);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.3.2
    #[test]
    fn scan_with_a_host_filters_menus_through_the_import_graph() {
        let (root, mut session) = dendritic_root("scan-host");
        let all = call(&mut session, "page.list", json!({}));
        assert_eq!(all["result"]["pages"].as_array().unwrap().len(), 2);
        let only_alpha = call(&mut session, "page.list", json!({"host": "alpha"}));
        let pages = only_alpha["result"]["pages"].as_array().unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0]["title"], "Alpha");
        let only_beta = call(&mut session, "page.list", json!({"host": "beta"}));
        let pages = only_beta["result"]["pages"].as_array().unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0]["title"], "Beta");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.3.3
    // INVENTORY: rpc.3.4
    #[test]
    fn page_list_returns_pages_with_file_ids_and_option_paths() {
        let (root, mut session) = root("page-list", "  networking.hostName = \"vm\";");
        let response = call(&mut session, "page.list", json!({}));
        let pages = response["result"]["pages"].as_array().unwrap();
        let hosts = response["result"]["hosts"].as_array().unwrap();
        assert_eq!(hosts.len(), 0);
        assert_eq!(pages.len(), 1);
        assert_eq!(
            pages[0]["id"],
            root.join("modules/system.nix").display().to_string()
        );
        let records = pages[0]["records"].as_array().unwrap();
        assert!(records.iter().all(Value::is_string));
        assert!(records.iter().any(|path| path == "networking.hostName"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.3.5
    #[test]
    fn files_without_a_menu_block_are_not_pages_or_counted() {
        let (root, mut session) = session_with(
            "no-menu",
            &[
                (
                    "modules/system.nix",
                    &menu("  networking.hostName = \"vm\";"),
                ),
                (
                    "modules/plain.nix",
                    "{ ... }: { networking.domain = \"x\"; }\n",
                ),
            ],
        );
        let opened = call(
            &mut session,
            "session.open",
            json!({"root": root.display().to_string()}),
        );
        assert_eq!(opened["result"]["menus"], 1);
        let response = call(&mut session, "page.list", json!({}));
        let pages = response["result"]["pages"].as_array().unwrap();
        assert_eq!(pages.len(), 1);
        assert!(pages
            .iter()
            .all(|page| page["id"].as_str().unwrap().ends_with("system.nix")));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.5.1
    #[test]
    fn page_describe_uses_local_metadata_by_default() {
        let (root, mut session) = root("describe-local", "  networking.hostName = \"vm\";");
        let response = call(&mut session, "page.describe", json!({"file": file(&root)}));
        let controls = response["result"]["controls"].as_array().unwrap();
        assert!(!controls.is_empty());
        assert_eq!(controls[0]["path"], "networking.hostName");
        assert_eq!(controls[0]["value"], "\"vm\"");
        assert_eq!(controls[0]["widget"], "text");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.5.2
    // INVENTORY: rpc.5.3
    #[test]
    fn metadata_environment_switches_still_return_controls() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let (root, mut session) = root("describe-metadata", "  networking.hostName = \"vm\";");
        let _metadata = EnvVar::set("NIX_WEB_GUI_METADATA", "1");
        let response = call(&mut session, "page.describe", json!({"file": file(&root)}));
        assert!(!response["result"]["controls"]
            .as_array()
            .unwrap()
            .is_empty());
        let _skip = EnvVar::set("NIX_WEB_GUI_SKIP_METADATA", "1");
        let response = call(&mut session, "page.describe", json!({"file": file(&root)}));
        assert!(!response["result"]["controls"]
            .as_array()
            .unwrap()
            .is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.5.4
    #[test]
    fn page_describe_rejects_an_unknown_page() {
        let (root, mut session) = root("describe-unknown", "  networking.hostName = \"vm\";");
        let response = call(
            &mut session,
            "page.describe",
            json!({"file": "/tmp/not-a-page.nix"}),
        );
        assert_eq!(response["error"]["code"], -32011);
        assert_eq!(
            response["error"]["message"],
            "unknown page: /tmp/not-a-page.nix"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.5.5
    #[test]
    fn composite_children_stop_at_depth_six() {
        let (root, mut session) = root(
            "describe-depth",
            "  /* @option widget = \"submodule\"; */\n  demo = { a = { b = { c = { d = { e = { f = { g = { h = 1; }; }; }; }; }; }; }; };",
        );
        let response = call(&mut session, "page.describe", json!({"file": file(&root)}));
        let controls = response["result"]["controls"].as_array().unwrap().clone();
        fn depths(controls: &[Value], out: &mut Vec<i64>) {
            for control in controls {
                out.push(control["depth"].as_i64().unwrap_or(-1));
                if let Some(children) = control["children"].as_array() {
                    depths(children, out);
                }
            }
        }
        let mut found = Vec::new();
        depths(&controls, &mut found);
        assert!(found.iter().all(|depth| *depth <= 6), "{found:?}");
        assert!(found.iter().any(|depth| *depth >= 1), "{found:?}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.6.1
    #[test]
    fn control_get_rejects_an_unknown_path() {
        let (root, mut session) = root("control-get", "  networking.hostName = \"vm\";");
        let response = call(
            &mut session,
            "control.get",
            json!({"path": "services.nope.missing"}),
        );
        assert_eq!(response["error"]["code"], -32011);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("unknown option path:"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.6.3
    #[test]
    fn control_set_typed_serializes_the_canonical_literal() {
        let (root, mut session) = root("set-typed", "  services.pipewire.enable = false;");
        let response = call(
            &mut session,
            "control.setTyped",
            json!({"path": "services.pipewire.enable", "widget": "switch", "value": true}),
        );
        assert_eq!(response["result"]["staged"], true);
        assert_eq!(response["result"]["value"], "true");
        let preview = call(&mut session, "edits.preview", json!({}));
        assert_eq!(preview["result"]["edits"][0]["after"], "true");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.6.4
    #[test]
    fn control_set_typed_falls_back_to_the_inferred_widget() {
        let (root, mut session) = root("set-typed-fallback", "  demo.name = \"old\";");
        for params in [
            json!({"path": "demo.name", "widget": "no-such-widget", "value": "new"}),
            json!({"path": "demo.name", "value": "new"}),
        ] {
            let response = call(&mut session, "control.setTyped", params);
            assert!(response.get("error").is_none(), "{response}");
            assert_eq!(response["result"]["value"], "\"new\"");
            assert_eq!(response["result"]["staged"], true);
        }
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.6.5
    #[test]
    fn control_reset_reports_whether_an_edit_existed() {
        let (root, mut session) = root("control-reset", "  networking.hostName = \"vm\";");
        call(
            &mut session,
            "control.set",
            json!({"path": "networking.hostName", "value": "\"other\""}),
        );
        let first = call(
            &mut session,
            "control.reset",
            json!({"path": "networking.hostName"}),
        );
        assert_eq!(first["result"]["staged"], true);
        let second = call(
            &mut session,
            "control.reset",
            json!({"path": "networking.hostName"}),
        );
        assert_eq!(second["result"]["staged"], false);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.6.6
    #[test]
    fn control_describe_matches_the_page_control() {
        let (root, mut session) = root("control-describe", "  networking.hostName = \"vm\";");
        let page = call(&mut session, "page.describe", json!({"file": file(&root)}));
        let expected = &page["result"]["controls"][0];
        let described = call(
            &mut session,
            "control.describe",
            json!({"path": "networking.hostName"}),
        );
        let control = &described["result"];
        for field in ["widget", "value", "choices", "file"] {
            assert_eq!(control[field], expected[field], "{field}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    fn style_root(
        label: &str,
        widget: &str,
        package_option: &str,
    ) -> (PathBuf, Option<SettingsSession>) {
        session_with(
            label,
            &[(
                "modules/system.nix",
                &menu(&format!(
                    "  /* @option widget = \"{widget}\"; packageOption = \"{package_option}\"; */\n  demo.style = \"monospace\";\n  /* @option widget = \"package\"; */\n  demo.package = \"pkgs.monospace\";"
                )),
            )],
        )
    }

    fn first_style(kind: &str) -> (String, String) {
        let (root, mut session) = root("style-catalog", "  demo.value = \"x\";");
        let response = call(&mut session, "catalog.styles", json!({"kind": kind}));
        let entry = &response["result"][0];
        let value = entry["value"].as_str().unwrap().to_string();
        let package = entry["package"].as_str().unwrap().to_string();
        let _ = std::fs::remove_dir_all(root);
        (value, package)
    }

    // INVENTORY: rpc.7.1
    #[test]
    fn selecting_a_font_stages_the_package() {
        let (value, package) = first_style("fonts");
        let (root, mut session) = style_root("font-package", "font", "demo.package");
        let response = call(
            &mut session,
            "control.setTyped",
            json!({"path": "demo.style", "widget": "font", "value": value}),
        );
        assert_eq!(response["result"]["packagePath"], "demo.package");
        assert_eq!(response["result"]["packageValue"], package);
        let state = call(&mut session, "session.state", json!({}));
        assert_eq!(state["result"]["staged"], 2);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.7.2
    #[test]
    fn selecting_an_icon_theme_stages_the_package() {
        let (value, package) = first_style("icons");
        let (root, mut session) = style_root("icon-package", "icon-theme", "demo.package");
        let response = call(
            &mut session,
            "control.setTyped",
            json!({"path": "demo.style", "widget": "icon-theme", "value": value}),
        );
        assert_eq!(response["result"]["packageValue"], package);
        let state = call(&mut session, "session.state", json!({}));
        assert_eq!(state["result"]["staged"], 2);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.7.3
    #[test]
    fn selecting_a_cursor_theme_stages_the_package() {
        let (value, package) = first_style("cursors");
        let (root, mut session) = style_root("cursor-package", "cursor-theme", "demo.package");
        let response = call(
            &mut session,
            "control.setTyped",
            json!({"path": "demo.style", "widget": "cursor-theme", "value": value}),
        );
        assert_eq!(response["result"]["packageValue"], package);
        let state = call(&mut session, "session.state", json!({}));
        assert_eq!(state["result"]["staged"], 2);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.7.4
    #[test]
    fn a_package_option_equal_to_the_control_path_stages_once() {
        let (value, _) = first_style("fonts");
        let (root, mut session) = style_root("font-self", "font", "demo.style");
        let response = call(
            &mut session,
            "control.setTyped",
            json!({"path": "demo.style", "widget": "font", "value": value}),
        );
        assert!(response["result"].get("packagePath").is_none());
        let state = call(&mut session, "session.state", json!({}));
        assert_eq!(state["result"]["staged"], 1);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.7.5
    #[test]
    fn a_value_absent_from_the_catalog_stages_no_package() {
        let (root, mut session) = style_root("font-missing", "font", "demo.package");
        let response = call(
            &mut session,
            "control.setTyped",
            json!({"path": "demo.style", "widget": "font", "value": "definitely-not-in-the-catalog"}),
        );
        assert!(response.get("error").is_none(), "{response}");
        assert!(response["result"].get("packagePath").is_none());
        let state = call(&mut session, "session.state", json!({}));
        assert_eq!(state["result"]["staged"], 1);
        let _ = std::fs::remove_dir_all(root);
    }

    fn two_file_root(label: &str) -> (PathBuf, Option<SettingsSession>) {
        session_with(
            label,
            &[
                ("modules/a.nix", &menu("  demo.a = \"one\";")),
                ("modules/b.nix", &menu("  demo.b = \"two\";")),
            ],
        )
    }

    // INVENTORY: rpc.8.1
    #[test]
    fn edits_preview_reports_every_staged_edit_without_writing() {
        let (root, mut session) = two_file_root("preview");
        call(
            &mut session,
            "control.set",
            json!({"path": "demo.a", "value": "\"changed-a\""}),
        );
        call(
            &mut session,
            "control.set",
            json!({"path": "demo.b", "value": "\"changed-b\""}),
        );
        let before_a = std::fs::read_to_string(root.join("modules/a.nix")).unwrap();
        let response = call(&mut session, "edits.preview", json!({}));
        let edits = response["result"]["edits"].as_array().unwrap();
        assert_eq!(edits.len(), 2);
        for edit in edits {
            for field in ["file", "start", "end", "before", "after"] {
                assert!(edit.get(field).is_some(), "missing {field}");
            }
        }
        assert_eq!(
            std::fs::read_to_string(root.join("modules/a.nix")).unwrap(),
            before_a
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.8.2
    #[test]
    fn edits_preview_returns_a_null_before_for_an_unreadable_span() {
        let (root, mut session) = two_file_root("preview-truncated");
        call(
            &mut session,
            "control.set",
            json!({"path": "demo.a", "value": "\"changed\""}),
        );
        std::fs::write(root.join("modules/a.nix"), "").unwrap();
        let response = call(&mut session, "edits.preview", json!({}));
        let edit = &response["result"]["edits"][0];
        assert_eq!(edit["before"], Value::Null);
        assert_eq!(edit["after"], "\"changed\"");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.8.3
    // INVENTORY: rpc.8.4
    #[test]
    fn edits_apply_writes_every_file_clears_staging_and_rescans() {
        let (root, mut session) = two_file_root("apply");
        call(
            &mut session,
            "control.set",
            json!({"path": "demo.a", "value": "\"changed-a\""}),
        );
        call(
            &mut session,
            "control.set",
            json!({"path": "demo.b", "value": "\"changed-b\""}),
        );
        let response = call(&mut session, "edits.apply", json!({}));
        assert_eq!(response["result"]["files"], 2);
        assert!(std::fs::read_to_string(root.join("modules/a.nix"))
            .unwrap()
            .contains("changed-a"));
        assert!(std::fs::read_to_string(root.join("modules/b.nix"))
            .unwrap()
            .contains("changed-b"));
        let state = call(&mut session, "session.state", json!({}));
        assert_eq!(state["result"]["staged"], 0);
        let preview = call(&mut session, "edits.preview", json!({}));
        assert!(preview["result"]["edits"].as_array().unwrap().is_empty());
        let record = call(&mut session, "control.get", json!({"path": "demo.a"}));
        assert_eq!(record["result"]["value"], "\"changed-a\"");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.8.5
    #[test]
    fn edits_apply_rejects_an_unparseable_literal_without_writing() {
        let (root, mut session) = two_file_root("apply-invalid");
        let before_a = std::fs::read_to_string(root.join("modules/a.nix")).unwrap();
        call(
            &mut session,
            "control.set",
            json!({"path": "demo.a", "value": "\"valid\""}),
        );
        call(
            &mut session,
            "control.set",
            json!({"path": "demo.b", "value": "{ broken = ; }"}),
        );
        let response = call(&mut session, "edits.apply", json!({}));
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(
            std::fs::read_to_string(root.join("modules/a.nix")).unwrap(),
            before_a
        );
        let _ = std::fs::remove_dir_all(root);
    }

    fn structure_root(label: &str) -> (PathBuf, Option<SettingsSession>) {
        session_with(
            label,
            &[(
                "modules/system.nix",
                &menu(
                    "  /* @option widget = \"submodule\"; */\n  demo.entry = {\n    /* @option widget = \"text\"; */\n    shell = \"bash\";\n  };\n  /* @option widget = \"users\"; */\n  demo.users = {\n    alice = { isNormalUser = true; extraGroups = [ \"wheel\" ]; hashedPassword = \"$y$fixture\"; };\n    bob = { };\n  };\n  /* @option widget = \"list\"; */\n  demo.items = [ \"one\" \"two\" ];",
                ),
            )],
        )
    }

    // INVENTORY: rpc.10.1
    #[test]
    fn structure_add_refuses_while_edits_are_staged() {
        let (root, mut session) = structure_root("structure-add-staged");
        call(
            &mut session,
            "control.set",
            json!({"path": "demo.entry", "value": "{ }"}),
        );
        let response = call(
            &mut session,
            "structure.add",
            json!({"path": "demo.entry", "key": "fresh"}),
        );
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(
            response["error"]["message"],
            "save or discard staged changes before adding a row"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.10.2
    #[test]
    fn structure_remove_refuses_the_selected_widget_itself() {
        let (root, mut session) = structure_root("structure-remove-self");
        let response = call(
            &mut session,
            "structure.remove",
            json!({"parent": "demo.entry", "child": "demo.entry"}),
        );
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(
            response["error"]["message"],
            "the selected widget itself cannot be removed"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.10.3
    #[test]
    fn structure_rename_rejects_an_existing_key() {
        let (root, mut session) = structure_root("structure-rename");
        let response = call(
            &mut session,
            "structure.rename",
            json!({"parent": "demo.users", "child": "demo.users.alice", "key": "bob"}),
        );
        assert_eq!(response["error"]["code"], -32012);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("already exists in this list"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.10.4
    #[test]
    fn structure_move_refuses_an_offset_past_the_edge() {
        let (root, mut session) = structure_root("structure-move");
        let response = call(
            &mut session,
            "structure.move",
            json!({"parent": "demo.items", "child": "demo.items.[0]", "offset": -1}),
        );
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(
            response["error"]["message"],
            "the row is already at the edge"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.10.5
    #[test]
    fn structure_add_field_updates_an_existing_field() {
        let (root, mut session) = structure_root("structure-field");
        call(
            &mut session,
            "control.describe",
            json!({"path": "demo.entry"}),
        );
        let response = call(
            &mut session,
            "structure.addField",
            json!({"parent": "demo.entry", "field": "shell", "literal": "\"zsh\""}),
        );
        assert!(response.get("error").is_none(), "{response}");
        let text = std::fs::read_to_string(root.join("modules/system.nix")).unwrap();
        assert_eq!(text.matches("shell =").count(), 1, "{text}");
        assert!(text.contains("shell = \"zsh\""), "{text}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.10.6
    #[test]
    fn every_structure_failure_uses_minus_32012() {
        let (root, mut session) = structure_root("structure-codes");
        let failures = [
            call(
                &mut session,
                "control.set",
                json!({"path": "demo.entry", "value": "{ }"}),
            ),
            call(
                &mut session,
                "structure.add",
                json!({"path": "demo.entry", "key": "fresh"}),
            ),
            call(
                &mut session,
                "structure.remove",
                json!({"parent": "demo.entry", "child": "demo.entry"}),
            ),
            call(
                &mut session,
                "structure.rename",
                json!({"parent": "demo.users", "child": "demo.users.alice", "key": "bob"}),
            ),
            call(
                &mut session,
                "structure.move",
                json!({"parent": "demo.items", "child": "demo.items.[0]", "offset": -1}),
            ),
        ];
        for response in &failures[1..] {
            assert_eq!(response["error"]["code"], -32012, "{response}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    fn prepend_path(dir: &Path) -> EnvVar {
        let old = std::env::var_os("PATH").unwrap_or_default();
        EnvVar::set(
            "PATH",
            format!("{}:{}", dir.display(), old.to_string_lossy()),
        )
    }

    fn fake_nix(dir: &Path, registry: &str, settings: &str) {
        let body = format!(
            "#!/bin/sh\nif [ -n \"$NSG_PLUGIN_ID\" ]; then\n  printf '%s' '{settings}'\nelse\n  printf '%s' '{registry}'\nfi\n"
        );
        script(dir, "nix", &body);
    }

    // INVENTORY: rpc.11.1
    #[test]
    fn plugins_registry_reports_a_read_failure_without_failing_the_call() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let bin = fresh("plugins-failure-bin");
        script(&bin, "nix", "#!/bin/sh\nexit 1\n");
        let _path = prepend_path(&bin);
        let (root, mut session) = root("plugins-failure", "  demo.value = \"x\";");
        let response = call(&mut session, "plugins.registry", json!({}));
        assert!(response.get("error").is_none(), "{response}");
        assert!(response["result"]["plugins"].as_array().unwrap().is_empty());
        assert!(!response["result"]["error"].as_str().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(root);
        drop(_path);
        let _ = std::fs::remove_dir_all(bin);
    }

    // INVENTORY: rpc.11.2
    // INVENTORY: rpc.11.3
    #[test]
    fn plugins_registry_and_settings_expose_the_registry_entries() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let bin = fresh("plugins-registry-bin");
        fake_nix(
            &bin,
            r#"{"plugins":[{"id":"demo","name":"Demo","description":"A demo","category":"Widgets","repo":"example/demo","settings":"settings.qml"}]}"#,
            r#"{"id":"demo","settings":"PluginSettings { ToggleSetting { settingKey: \"enabled\"; label: \"Enabled\"; defaultValue: true } StringSetting { settingKey: \"name\"; label: \"Name\"; defaultValue: \"\" } }"}"#,
        );
        let _path = prepend_path(&bin);
        let (root, mut session) = root("plugins-registry", "  demo.value = \"x\";");
        let registry = call(&mut session, "plugins.registry", json!({}));
        let plugin = &registry["result"]["plugins"][0];
        for field in ["id", "name", "description", "category", "repo", "settings"] {
            assert!(!plugin[field].is_null(), "missing {field}: {registry}");
        }
        let settings = call(&mut session, "plugins.settings", json!({"id": "demo"}));
        assert!(settings["result"]["qml"]
            .as_str()
            .unwrap()
            .contains("PluginSettings"));
        let _ = std::fs::remove_dir_all(root);
        drop(_path);
        let _ = std::fs::remove_dir_all(bin);
    }

    // INVENTORY: rpc.11.4
    // INVENTORY: rpc.24.2
    #[cfg(feature = "ojuny-widgets")]
    #[test]
    fn plugins_schema_parses_the_qml_into_typed_controls() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let bin = fresh("plugins-schema-bin");
        fake_nix(
            &bin,
            r#"{"plugins":[]}"#,
            r#"{"id":"demo","settings":"PluginSettings { ToggleSetting { settingKey: \"enabled\"; label: \"Enabled\"; defaultValue: true } StringSetting { settingKey: \"name\"; label: \"Name\"; defaultValue: \"\" } }"}"#,
        );
        let _path = prepend_path(&bin);
        let (root, mut session) = root("plugins-schema", "  demo.value = \"x\";");
        let response = call(&mut session, "plugins.schema", json!({"id": "demo"}));
        assert!(response.get("error").is_none(), "{response}");
        let controls = response["result"].as_array().unwrap();
        assert_eq!(controls.len(), 2);
        assert_eq!(controls[0]["kind"], "bool");
        assert_eq!(controls[1]["kind"], "text");
        let _ = std::fs::remove_dir_all(root);
        drop(_path);
        let _ = std::fs::remove_dir_all(bin);
    }

    // INVENTORY: rpc.12.1
    #[test]
    fn menu_providers_default_top_level_to_true() {
        let (root, mut session) = root("menu-providers", "  demo.value = \"x\";");
        let default = call(&mut session, "menu.providers", json!({}));
        let nested = call(&mut session, "menu.providers", json!({"topLevel": false}));
        let default_len = default["result"].as_array().unwrap().len();
        let nested_len = nested["result"].as_array().unwrap().len();
        assert!(default_len > nested_len, "{default} {nested}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.12.2
    #[test]
    fn menu_providers_return_labels_values_and_fields() {
        let (root, mut session) = root("menu-provider-fields", "  demo.value = \"x\";");
        let response = call(&mut session, "menu.providers", json!({}));
        let provider = &response["result"][0];
        assert!(provider["label"].as_str().unwrap().len() > 0);
        assert!(provider.get("provider").is_some());
        assert!(provider["fields"].is_array());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.12.3
    #[test]
    fn menu_field_help_returns_null_for_an_unknown_field() {
        let (root, mut session) = root("menu-field-help", "  demo.value = \"x\";");
        let response = call(
            &mut session,
            "menu.fieldHelp",
            json!({"name": "no-such-field"}),
        );
        assert!(response.get("error").is_none(), "{response}");
        assert_eq!(response["result"], Value::Null);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.12.4
    // INVENTORY: rpc.12.5
    #[test]
    fn grid_metadata_returns_sizes_and_profiles() {
        let (root, mut session) = root("grid-metadata", "  demo.value = \"x\";");
        let response = call(&mut session, "grid.metadata", json!({}));
        let sizes = response["result"]["sizes"].as_array().unwrap();
        let profiles = response["result"]["profiles"].as_array().unwrap();
        assert!(!sizes.is_empty());
        assert!(!profiles.is_empty());
        for size in sizes {
            assert!(size["w"].as_u64().is_some());
            assert!(size["h"].as_u64().is_some());
            assert!(size["label"].as_str().is_some());
        }
        assert!(profiles[0]["registry"].is_array());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.13.1
    // INVENTORY: rpc.13.4
    #[test]
    fn catalog_styles_fonts_carry_every_field_and_png_previews() {
        let (root, mut session) = root("catalog-fonts", "  demo.value = \"x\";");
        let response = call(&mut session, "catalog.styles", json!({"kind": "fonts"}));
        let entries = response["result"].as_array().unwrap();
        assert!(!entries.is_empty());
        let entry = &entries[0];
        for field in [
            "label",
            "value",
            "package",
            "monospace",
            "variant",
            "preview",
        ] {
            assert!(entry.get(field).is_some(), "missing {field}");
        }
        let preview = entry["preview"].as_str().unwrap();
        let encoded = preview.strip_prefix("data:image/png;base64,").unwrap();
        assert!(encoded.starts_with("iVBORw0KGgo"), "{encoded}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.13.2
    #[test]
    fn catalog_styles_icons_return_preview_thumbnails() {
        let (root, mut session) = root("catalog-icons", "  demo.value = \"x\";");
        let response = call(&mut session, "catalog.styles", json!({"kind": "icons"}));
        let entries = response["result"].as_array().unwrap();
        assert!(!entries.is_empty());
        for entry in entries {
            assert!(
                !entry["previews"].as_array().unwrap().is_empty()
                    || entry["preview"].as_str().is_some(),
                "{entry}"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.13.3
    #[test]
    fn catalog_styles_cursors_return_themes() {
        let (root, mut session) = root("catalog-cursors", "  demo.value = \"x\";");
        let response = call(&mut session, "catalog.styles", json!({"kind": "cursors"}));
        let entries = response["result"].as_array().unwrap();
        assert!(!entries.is_empty());
        for entry in entries {
            assert!(!entry["label"].as_str().unwrap_or_default().is_empty());
            assert!(entry["value"].as_str().is_some());
            assert!(entry["package"].as_str().is_some());
        }
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.13.5
    #[test]
    fn catalog_styles_rejects_an_unknown_kind() {
        let (root, mut session) = root("catalog-unknown", "  demo.value = \"x\";");
        let response = call(&mut session, "catalog.styles", json!({"kind": "nope"}));
        assert_eq!(response["error"]["code"], -32012);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown style catalog"));
        let _ = std::fs::remove_dir_all(root);
    }

    fn media_session(label: &str, extra: &str) -> (PathBuf, Option<SettingsSession>) {
        let (root, session) = session_with(
            label,
            &[(
                "modules/system.nix",
                &menu(&format!(
                    "  /* @option widget = \"wallpaper\"; wallpaperDir = \"./wallpapers\"; {extra} */\n  demo.wallpaper = null;"
                )),
            )],
        );
        std::fs::create_dir_all(root.join("modules/wallpapers")).unwrap();
        (root, session)
    }

    // INVENTORY: rpc.14.1
    // INVENTORY: rpc.14.6
    #[test]
    fn preview_list_sorts_files_and_rejects_an_unknown_path() {
        let (root, mut session) = media_session("preview-list", "");
        let directory = root.join("modules/wallpapers");
        std::fs::write(directory.join("b.png"), b"b").unwrap();
        std::fs::write(directory.join("a.png"), b"a").unwrap();
        let response = call(
            &mut session,
            "preview.list",
            json!({"path": "demo.wallpaper"}),
        );
        let files = response["result"]["files"].as_array().unwrap();
        assert_eq!(files[0]["name"], "a.png");
        assert_eq!(files[1]["name"], "b.png");
        for file in files {
            assert!(file["value"].as_str().is_some());
            assert!(file["path"].as_str().unwrap().ends_with(".png"));
        }
        let unknown = call(
            &mut session,
            "preview.list",
            json!({"path": "services.nope.missing"}),
        );
        assert_eq!(unknown["error"]["code"], -32011);
        assert!(unknown["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("unknown option path:"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.14.2
    // INVENTORY: rpc.14.3
    #[test]
    fn preview_list_only_attempts_presets_when_declared() {
        let (root, mut session) = media_session("preview-presets", "");
        std::fs::write(root.join("modules/wallpapers/a.png"), b"a").unwrap();
        let plain = call(
            &mut session,
            "preview.list",
            json!({"path": "demo.wallpaper"}),
        );
        assert!(plain["result"]["presets"].as_array().unwrap().is_empty());
        assert_eq!(plain["result"]["presetError"], Value::Null);
        let _ = std::fs::remove_dir_all(root);

        let (root, mut session) = media_session(
            "preview-presets-source",
            "presetSource = \"missing-preset-source\"; presetOption = \"demo.preset\";",
        );
        std::fs::write(root.join("modules/wallpapers/a.png"), b"a").unwrap();
        let declared = call(
            &mut session,
            "preview.list",
            json!({"path": "demo.wallpaper"}),
        );
        assert!(!declared["result"]["presetError"].is_null(), "{declared}");
        assert_eq!(declared["result"]["files"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.14.4
    #[test]
    fn preview_media_failures_use_minus_32011() {
        let (root, mut session) = root("preview-failure", "  networking.hostName = \"vm\";");
        for method in ["preview.upload", "preview.read", "preview.delete"] {
            let response = call(
                &mut session,
                method,
                json!({"path": "networking.hostName", "name": "a.png", "data": ""}),
            );
            assert_eq!(response["error"]["code"], -32011, "{method}: {response}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.15.1
    #[test]
    fn users_hash_password_rejects_an_empty_password() {
        let (root, mut session) = root("hash-empty", "  demo.value = \"x\";");
        let response = call(&mut session, "users.hashPassword", json!({"password": ""}));
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(response["error"]["message"], "password cannot be empty");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.15.2
    #[test]
    fn users_hash_password_returns_the_hasher_output() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let bin = fresh("hash-bin");
        script(
            &bin,
            "mkpasswd",
            "#!/bin/sh\ncat >/dev/null\nprintf '%s\\n' '$y$j9T$abc'\n",
        );
        let _path = prepend_path(&bin);
        let (root, mut session) = root("hash", "  demo.value = \"x\";");
        let response = call(
            &mut session,
            "users.hashPassword",
            json!({"password": "hunter2"}),
        );
        assert_eq!(response["result"]["hash"], "$y$j9T$abc");
        let _ = std::fs::remove_dir_all(root);
        drop(_path);
        let _ = std::fs::remove_dir_all(bin);
    }

    // INVENTORY: rpc.15.5
    #[test]
    fn users_hash_password_uses_stdin_for_the_secret() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let bin = fresh("hash-stdin-bin");
        let capture = fresh("hash-stdin-capture");
        script(
            &bin,
            "mkpasswd",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat > '{}'\nprintf '%s\\n' '$y$fake'\n",
                capture.join("argv").display(),
                capture.join("stdin").display()
            ),
        );
        let _path = prepend_path(&bin);
        let (root, mut session) = root("hash-stdin", "  demo.value = \"x\";");
        let response = call(
            &mut session,
            "users.hashPassword",
            json!({"password": "S3CRET-MARKER"}),
        );
        assert_eq!(response["result"]["hash"], "$y$fake");
        let argv = std::fs::read_to_string(capture.join("argv")).unwrap();
        let stdin = std::fs::read_to_string(capture.join("stdin")).unwrap();
        assert!(!argv.contains("S3CRET-MARKER"), "{argv}");
        assert!(stdin.contains("S3CRET-MARKER"), "{stdin}");
        let _ = std::fs::remove_dir_all(root);
        drop(_path);
        let _ = std::fs::remove_dir_all(bin);
        let _ = std::fs::remove_dir_all(capture);
    }

    fn config_home(label: &str, config: Option<Value>) -> PathBuf {
        let home = fresh(label);
        if let Some(config) = config {
            std::fs::create_dir_all(home.join("nix-settings-gui")).unwrap();
            std::fs::write(
                home.join("nix-settings-gui/config.json"),
                serde_json::to_string_pretty(&config).unwrap(),
            )
            .unwrap();
        }
        home
    }

    // INVENTORY: rpc.16.1
    // INVENTORY: rpc.16.2
    #[test]
    fn config_get_returns_defaults_and_set_keeps_omitted_fields() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let home = config_home("config-defaults", None);
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", &home);
        let (root, mut session) = root("config-defaults", "  demo.value = \"x\";");
        let defaults = call(&mut session, "config.get", json!({}));
        assert_eq!(defaults["result"]["live_apply"], true);
        assert_eq!(defaults["result"]["rebuild_command"], "ojuny rebuild");
        assert_eq!(defaults["result"]["show_splash_on_reload"], false);
        assert_eq!(
            defaults["result"]["splash_start_command"],
            "ojuny-login-splash-start"
        );
        let saved = call(&mut session, "config.set", json!({"live_apply": false}));
        assert_eq!(saved["result"]["saved"], true);
        let updated = call(&mut session, "config.get", json!({}));
        assert_eq!(updated["result"]["live_apply"], false);
        assert_eq!(updated["result"]["rebuild_command"], "ojuny rebuild");
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(home);
    }

    // INVENTORY: rpc.16.3
    #[test]
    fn config_set_rejects_a_wrongly_typed_field() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let home = config_home("config-invalid", None);
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", &home);
        let response = call(&mut None, "config.set", json!({"live_apply": "yes"}));
        assert_eq!(response["error"]["code"], -32012);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("invalid config:"));
        let _ = std::fs::remove_dir_all(home);
    }

    // INVENTORY: rpc.16.4
    #[test]
    fn config_remember_requires_a_flake() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let home = config_home("config-remember-empty", None);
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", &home);
        for flake in ["", "   "] {
            let response = call(&mut None, "config.remember", json!({"flake": flake}));
            assert_eq!(response["error"]["code"], -32010);
            assert_eq!(response["error"]["message"], "flake is required");
        }
        let _ = std::fs::remove_dir_all(home);
    }

    // INVENTORY: rpc.16.5
    #[test]
    fn config_remember_moves_to_front_and_keeps_ten_paths() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let home = config_home("config-remember-order", None);
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", &home);
        for name in ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"] {
            call(
                &mut None,
                "config.remember",
                json!({"flake": format!("/tmp/{name}")}),
            );
        }
        call(&mut None, "config.remember", json!({"flake": "/tmp/e"}));
        call(&mut None, "config.remember", json!({"flake": "/tmp/k"}));
        let get = call(&mut None, "config.get", json!({}));
        let paths = get["result"]["recent_flake_paths"].as_array().unwrap();
        assert_eq!(paths.len(), 10);
        assert_eq!(paths[0], "/tmp/k");
        assert_eq!(paths[1], "/tmp/e");
        assert_eq!(paths.iter().filter(|path| **path == "/tmp/e").count(), 1);
        let _ = std::fs::remove_dir_all(home);
    }

    // INVENTORY: rpc.16.6
    #[test]
    fn config_write_failures_use_minus_32012() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let blocker = fresh("config-blocked");
        let blocked = blocker.join("not-a-directory");
        std::fs::write(&blocked, "x").unwrap();
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", &blocked);
        let response = call(&mut None, "config.set", json!({"live_apply": false}));
        assert_eq!(response["error"]["code"], -32012);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("cannot create config dir:"));
        let _ = std::fs::remove_dir_all(blocker);
    }

    // INVENTORY: rpc.17.1
    #[test]
    fn apply_run_rejects_an_unknown_path() {
        let (root, mut session) = root("apply-unknown", "  demo.value = \"x\";");
        let response = call(
            &mut session,
            "apply.run",
            json!({"path": "services.nope.missing", "value": "1"}),
        );
        assert_eq!(response["error"]["code"], -32011);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("unknown option path:"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.17.2
    #[test]
    fn apply_run_requires_an_apply_command() {
        let (root, mut session) = root("apply-missing", "  demo.value = \"x\";");
        let response = call(
            &mut session,
            "apply.run",
            json!({"path": "demo.value", "value": "\"y\""}),
        );
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(
            response["error"]["message"],
            "this option has no apply command"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.17.3
    #[test]
    fn apply_run_substitutes_the_plain_value() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let (root, mut session) = root(
            "apply-plain",
            "  /* @option widget = \"text\"; applyCommand = \"echo %%val%%\"; */\n  demo.value = \"before\";",
        );
        let (response, notes) = call_with_progress(
            &mut session,
            "apply.run",
            json!({"path": "demo.value", "value": "\"hello world\""}),
        );
        assert_eq!(response["result"]["applied"], true, "{response}");
        assert!(notes.iter().any(|note| note["params"]["line"]
            .as_str()
            .unwrap_or_default()
            .contains("hello world")));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.17.4
    // INVENTORY: rpc.24.5
    #[test]
    fn rebuild_command_returns_the_configured_command_or_an_error() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let home = config_home(
            "rebuild-command",
            Some(json!({"rebuild_command": "ojuny rebuild"})),
        );
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", &home);
        let response = call(&mut None, "rebuild.command", json!({}));
        assert_eq!(response["result"]["command"], "ojuny rebuild");
        let _ = std::fs::remove_dir_all(home);

        let home = config_home(
            "rebuild-command-empty",
            Some(json!({"rebuild_command": ""})),
        );
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", &home);
        let response = call(&mut None, "rebuild.command", json!({}));
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(
            response["error"]["message"],
            "no rebuild command configured"
        );
        let _ = std::fs::remove_dir_all(home);
    }

    // INVENTORY: rpc.17.5
    #[test]
    fn rebuild_run_streams_progress_and_returns_the_output() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let home = config_home(
            "rebuild-stream",
            Some(json!({"rebuild_command": "printf 'one\\ntwo\\n'"})),
        );
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", &home);
        let (root, mut session) = root("rebuild-stream", "  demo.value = \"x\";");
        let (response, notes) = call_with_progress(&mut session, "rebuild.run", json!({}));
        assert!(response.get("error").is_none(), "{response}");
        let lines: Vec<&str> = notes
            .iter()
            .filter(|note| note["params"]["job"] == "rebuild")
            .filter_map(|note| note["params"]["line"].as_str())
            .collect();
        assert!(lines.contains(&"one"), "{lines:?}");
        assert!(lines.contains(&"two"), "{lines:?}");
        assert!(response["result"]["output"]
            .as_str()
            .unwrap()
            .contains("one"));
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(home);
    }

    // INVENTORY: rpc.17.6
    #[test]
    fn a_failed_rebuild_returns_the_last_output_line() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let home = config_home(
            "rebuild-failure",
            Some(json!({"rebuild_command": "echo first; echo last; exit 1"})),
        );
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", &home);
        let bin = fresh("rebuild-failure-bin");
        script(
            &bin,
            "sh",
            "#!/bin/sh\nexec bash --noprofile --norc -c \"$2\"\n",
        );
        let _path = prepend_path(&bin);
        let (root, mut session) = root("rebuild-failure", "  demo.value = \"x\";");
        let response = call(&mut session, "rebuild.run", json!({}));
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(response["error"]["message"], "rebuild command failed: last");
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(home);
        drop(_path);
        let _ = std::fs::remove_dir_all(bin);
    }

    // INVENTORY: rpc.17.7
    #[test]
    fn a_rebuild_password_only_reaches_a_sudo_command() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let home = config_home(
            "rebuild-password-plain",
            Some(json!({"rebuild_command": "cat > captured.txt"})),
        );
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", &home);
        let (plain_root, mut session) = root("rebuild-password-plain", "  demo.value = \"x\";");
        call(
            &mut session,
            "rebuild.run",
            json!({"password": "S3CRET-MARKER"}),
        );
        assert_eq!(
            std::fs::read_to_string(plain_root.join("captured.txt")).unwrap(),
            ""
        );
        let _ = std::fs::remove_dir_all(plain_root);
        let _ = std::fs::remove_dir_all(home);

        let bin = fresh("rebuild-password-bin");
        let capture = fresh("rebuild-password-capture");
        script(
            &bin,
            "sudo",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\ncat > '{}'\n",
                capture.join("argv").display(),
                capture.join("stdin").display()
            ),
        );
        let _path = prepend_path(&bin);
        let home = config_home(
            "rebuild-password-sudo",
            Some(json!({"rebuild_command": "sudo true"})),
        );
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", &home);
        let (sudo_root, mut session) = root("rebuild-password-sudo", "  demo.value = \"x\";");
        let response = call(
            &mut session,
            "rebuild.run",
            json!({"password": "S3CRET-MARKER"}),
        );
        assert!(response.get("error").is_none(), "{response}");
        let argv = std::fs::read_to_string(capture.join("argv")).unwrap();
        let stdin = std::fs::read_to_string(capture.join("stdin")).unwrap();
        assert!(argv.contains("-S"), "{argv}");
        assert!(stdin.contains("S3CRET-MARKER"), "{stdin}");
        let _ = std::fs::remove_dir_all(sudo_root);
        let _ = std::fs::remove_dir_all(home);
        drop(_path);
        let _ = std::fs::remove_dir_all(bin);
        let _ = std::fs::remove_dir_all(capture);
    }

    fn git_run(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn git_commit_file(dir: &Path, name: &str, body: &str, message: &str) -> String {
        std::fs::write(dir.join(name), body).unwrap();
        git_run(dir, &["add", "-A", "."]);
        git_run(dir, &["commit", "-m", message]);
        git_run(dir, &["rev-parse", "HEAD"]).trim().to_string()
    }

    fn git_repository(label: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = fresh(label);
        let origin = base.join("origin.git");
        std::fs::create_dir_all(&origin).unwrap();
        git_run(&origin, &["init", "--bare", "-b", "main"]);
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        git_run(&work, &["init", "-b", "main"]);
        git_run(
            &work,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        git_commit_file(&work, "file.txt", "one\n", "initial");
        git_run(&work, &["push", "-u", "origin", "main"]);
        (base, origin, work)
    }

    fn git_session(dir: &Path) -> Option<SettingsSession> {
        Some(SettingsSession::open(dir.to_str().unwrap()).unwrap())
    }

    // INVENTORY: rpc.18.1
    #[test]
    fn git_status_reports_the_worktree_state() {
        let (base, _origin, work) = git_repository("git-status");
        std::fs::write(work.join("file.txt"), "one\ntwo\n").unwrap();
        let mut session = git_session(&work);
        let response = call(&mut session, "git.status", json!({}));
        assert_eq!(response["result"]["branch"], "main");
        assert_eq!(response["result"]["upstream"], "origin/main");
        assert_eq!(response["result"]["dirty"], true);
        assert!(response["result"]["ahead"].as_u64().is_some());
        assert!(response["result"]["behind"].as_u64().is_some());
        assert!(response["result"]["state"].as_str().is_some());
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: rpc.18.2
    #[test]
    fn git_status_rejects_a_non_repository() {
        let dir = fresh("git-no-repo");
        let mut session = git_session(&dir);
        let response = call(&mut session, "git.status", json!({}));
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(
            response["error"]["message"],
            "the flake directory is not a git repository"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    // INVENTORY: rpc.18.3
    #[test]
    fn git_diff_returns_status_and_patch() {
        let (base, _origin, work) = git_repository("git-diff");
        std::fs::write(work.join("file.txt"), "one\ntwo\n").unwrap();
        let mut session = git_session(&work);
        let response = call(&mut session, "git.diff", json!({}));
        let diff = response["result"]["diff"].as_str().unwrap();
        assert!(diff.contains("Status:"), "{diff}");
        assert!(diff.contains("+two"), "{diff}");
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: rpc.18.4
    #[test]
    fn git_pull_fast_forwards_and_reports_success() {
        let (base, origin, work) = git_repository("git-pull");
        let other = base.join("other");
        git_run(
            &base,
            &["clone", origin.to_str().unwrap(), other.to_str().unwrap()],
        );
        git_commit_file(&other, "other.txt", "two\n", "second");
        git_run(&other, &["push"]);
        let mut session = git_session(&work);
        let response = call(&mut session, "git.pull", json!({}));
        assert_eq!(response["result"]["pulled"], true);
        assert!(work.join("other.txt").is_file());
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: rpc.18.5
    #[test]
    fn git_commit_requires_a_message() {
        let (base, _origin, work) = git_repository("git-commit-empty");
        std::fs::write(work.join("file.txt"), "changed\n").unwrap();
        let head = git_run(&work, &["rev-parse", "HEAD"]).trim().to_string();
        let mut session = git_session(&work);
        let response = call(&mut session, "git.commit", json!({"message": ""}));
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(response["error"]["message"], "commit message is required");
        assert_eq!(git_run(&work, &["rev-parse", "HEAD"]).trim(), head);
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: rpc.18.6
    #[test]
    fn git_push_requires_an_upstream() {
        let base = fresh("git-push-no-upstream");
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        git_run(&work, &["init", "-b", "main"]);
        git_commit_file(&work, "file.txt", "one\n", "initial");
        let mut session = git_session(&work);
        let response = call(&mut session, "git.push", json!({}));
        assert_eq!(response["error"]["code"], -32012);
        assert_eq!(
            response["error"]["message"],
            "no upstream branch is configured"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: rpc.18.7
    #[test]
    fn git_sync_refuses_behind_and_diverged_branches() {
        let (base, origin, work) = git_repository("git-sync-behind");
        let other = base.join("other");
        git_run(
            &base,
            &["clone", origin.to_str().unwrap(), other.to_str().unwrap()],
        );
        git_commit_file(&other, "other.txt", "two\n", "second");
        git_run(&other, &["push"]);
        let head = git_run(&work, &["rev-parse", "HEAD"]).trim().to_string();
        let mut session = git_session(&work);
        let response = call(&mut session, "git.sync", json!({"message": "save"}));
        assert!(response.get("error").is_some());
        assert_eq!(git_run(&work, &["rev-parse", "HEAD"]).trim(), head);
        let _ = std::fs::remove_dir_all(base);

        let (base, origin, work) = git_repository("git-sync-diverged");
        let other = base.join("other");
        git_run(
            &base,
            &["clone", origin.to_str().unwrap(), other.to_str().unwrap()],
        );
        git_commit_file(&other, "other.txt", "two\n", "second");
        git_run(&other, &["push"]);
        let head = git_commit_file(&work, "local.txt", "local\n", "local");
        let mut session = git_session(&work);
        let response = call(&mut session, "git.sync", json!({"message": "save"}));
        assert!(response.get("error").is_some());
        assert_eq!(git_run(&work, &["rev-parse", "HEAD"]).trim(), head);
        let _ = std::fs::remove_dir_all(base);
    }

    fn flake_session(
        label: &str,
        flake: &str,
        modules: &[(&str, &str)],
    ) -> (PathBuf, Option<SettingsSession>) {
        let mut files: Vec<(&str, &str)> = vec![("flake.nix", flake)];
        files.extend_from_slice(modules);
        session_with(label, &files)
    }

    // INVENTORY: rpc.19.1
    #[test]
    fn flake_inputs_lists_inputs_nixpkgs_locked_and_missing() {
        let flake = "{ description = \"t\"; inputs.foo = { url = \"github:example/foo\"; flake = true; description = \"foo\"; }; inputs.nixpkgs.url = \"github:NixOS/nixpkgs\"; outputs = { self, ... }: { }; }\n";
        let (root, mut session) = flake_session("flake-inputs", flake, &[]);
        let response = call(&mut session, "flake.inputs", json!({}));
        for key in ["inputs", "nixpkgs", "locked", "missing"] {
            assert!(response["result"].get(key).is_some(), "missing {key}");
        }
        let input = &response["result"]["inputs"][0];
        for field in [
            "name",
            "url",
            "flake",
            "submodules",
            "lfs",
            "follows",
            "description",
        ] {
            assert!(input.get(field).is_some(), "missing {field}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.19.2
    #[test]
    fn flake_inputs_report_null_when_nixpkgs_or_the_lock_is_missing() {
        let flake = "{ description = \"t\"; inputs.foo.url = \"github:example/foo\"; outputs = { self, ... }: { }; }\n";
        let (root, mut session) = flake_session("flake-no-nixpkgs", flake, &[]);
        let response = call(&mut session, "flake.inputs", json!({}));
        assert_eq!(response["result"]["nixpkgs"], Value::Null);
        assert_eq!(response["result"]["locked"], Value::Null);
        assert_eq!(response["result"]["inputs"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.19.3
    #[test]
    fn flake_inputs_list_missing_declared_inputs() {
        let flake = "{ description = \"t\"; outputs = { self, ... }: { }; }\n";
        let module = "/* @inputs name = \"foo\"; url = \"https://example/foo\"; */\n{ ... }: { }\n";
        let (root, mut session) =
            flake_session("flake-missing", flake, &[("modules/inputs.nix", module)]);
        let response = call(&mut session, "flake.inputs", json!({}));
        let missing = response["result"]["missing"].as_array().unwrap();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0]["name"], "foo");
        assert_eq!(missing[0]["url"], "https://example/foo");
        assert!(missing[0]["file"]
            .as_str()
            .unwrap()
            .ends_with("modules/inputs.nix"));
        assert!(missing[0]["line"].as_u64().unwrap() >= 1);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.19.4
    #[test]
    fn flake_input_add_all_declares_every_missing_input() {
        let flake = "{ description = \"t\"; inputs.nixpkgs.url = \"github:NixOS/nixpkgs\"; outputs = { self, ... }: { }; }\n";
        let module = "/* @inputs name = \"alpha\"; url = \"https://example/alpha\"; */\n/* @inputs name = \"beta\"; url = \"https://example/beta\"; */\n{ ... }: { }\n";
        let (root, mut session) =
            flake_session("flake-add-all", flake, &[("modules/inputs.nix", module)]);
        let response = call(&mut session, "flake.input.addAll", json!({}));
        let added = response["result"]["added"].as_array().unwrap();
        assert_eq!(added.len(), 2);
        let text = std::fs::read_to_string(root.join("flake.nix")).unwrap();
        assert!(text.contains("alpha"), "{text}");
        assert!(text.contains("beta"), "{text}");
        let inputs = call(&mut session, "flake.inputs", json!({}));
        assert!(inputs["result"]["missing"].as_array().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.19.5
    #[test]
    fn flake_input_add_all_with_nothing_missing_is_a_no_op() {
        let flake = "{ description = \"t\"; inputs.nixpkgs.url = \"github:NixOS/nixpkgs\"; outputs = { self, ... }: { }; }\n";
        let (root, mut session) = flake_session("flake-add-none", flake, &[]);
        let before = std::fs::read_to_string(root.join("flake.nix")).unwrap();
        let response = call(&mut session, "flake.input.addAll", json!({}));
        assert!(response["result"]["added"].as_array().unwrap().is_empty());
        assert_eq!(
            std::fs::read_to_string(root.join("flake.nix")).unwrap(),
            before
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.19.6
    #[test]
    fn flake_input_upsert_defaults_flake_true_and_reloads() {
        let flake = "{ description = \"t\"; inputs = { }; outputs = { self, ... }: { }; }\n";
        let (root, mut session) = flake_session("flake-upsert", flake, &[]);
        let response = call(
            &mut session,
            "flake.input.upsert",
            json!({"name": "newinput", "url": "github:example/new"}),
        );
        assert_eq!(response["result"]["saved"], true);
        let text = std::fs::read_to_string(root.join("flake.nix")).unwrap();
        assert!(text.contains("newinput = {"), "{text}");
        assert!(!text.contains("flake = false"), "{text}");
        let inputs = call(&mut session, "flake.inputs", json!({}));
        let entry = inputs["result"]["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|input| input["name"] == "newinput")
            .unwrap();
        assert_eq!(entry["flake"], true);
        assert_eq!(entry["submodules"], false);
        assert_eq!(entry["lfs"], false);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.19.7
    #[test]
    fn flake_input_delete_removes_the_input_and_reloads() {
        let flake = "{ description = \"t\"; inputs.alpha.url = \"github:example/alpha\"; inputs.beta.url = \"github:example/beta\"; outputs = { self, ... }: { }; }\n";
        let (root, mut session) = flake_session("flake-delete", flake, &[]);
        let response = call(&mut session, "flake.input.delete", json!({"name": "alpha"}));
        assert_eq!(response["result"]["deleted"], true);
        let text = std::fs::read_to_string(root.join("flake.nix")).unwrap();
        assert!(!text.contains("alpha"), "{text}");
        assert!(text.contains("beta"), "{text}");
        let inputs = call(&mut session, "flake.inputs", json!({}));
        assert!(inputs["result"]["inputs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|input| input["name"] != "alpha"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.20.3
    #[test]
    fn mounts_mkfs_returns_a_ready_command() {
        let (root, mut session) = root("mounts-mkfs", "  demo.value = \"x\";");
        let response = call(
            &mut session,
            "mounts.mkfs",
            json!({"fsType": "ext4", "device": "/dev/sdb1"}),
        );
        let command = response["result"]["command"].as_str().unwrap();
        assert!(command.starts_with("mkfs.ext4"), "{command}");
        assert!(command.contains("/dev/sdb1"), "{command}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.20.4
    #[test]
    fn mounts_mkfs_rejects_an_unknown_filesystem() {
        let (root, mut session) = root("mounts-mkfs-unknown", "  demo.value = \"x\";");
        let response = call(
            &mut session,
            "mounts.mkfs",
            json!({"fsType": "nope", "device": "/dev/sdb1"}),
        );
        assert_eq!(response["error"]["code"], -32012);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("unknown filesystem:"));
        let _ = std::fs::remove_dir_all(root);
    }

    fn mounts_root(label: &str) -> (PathBuf, Option<SettingsSession>) {
        session_with(
            label,
            &[(
                "modules/system.nix",
                &menu(
                    "  /* @option widget = \"mounts\"; */\n  demo.mounts = {\n    \"/mnt/data\" = { device = \"/dev/sdb1\"; fsType = \"ext4\"; options = [ \"rw\" ]; };\n  };",
                ),
            )],
        )
    }

    // INVENTORY: rpc.20.5
    #[test]
    fn mounts_rows_returns_the_scanned_rows() {
        let (root, mut session) = mounts_root("mounts-rows");
        let response = call(
            &mut session,
            "mounts.rows",
            json!({"path": "demo.mounts"}),
        );
        assert!(response.get("error").is_none(), "{response}");
        let row = &response["result"]["rows"][0];
        assert_eq!(row["mountpoint"], "/mnt/data");
        assert_eq!(row["fsType"], "ext4");
        assert!(row["uuid"].is_null());
        assert!(row["requirements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|requirement| requirement == "trim"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.20.6
    #[test]
    fn mounts_save_rewrites_the_whole_literal() {
        let (root, mut session) = mounts_root("mounts-save");
        let response = call(
            &mut session,
            "mounts.save",
            json!({
                "path": "demo.mounts",
                "rows": [
                    {
                        "mountpoint": "/mnt/new",
                        "device": "/dev/sdc1",
                        "fsType": "ext4",
                        "options": ["rw", "nofail"],
                        "optionsPresent": true,
                        "neededForBoot": false,
                        "extras": [{ "name": "label", "value": "\"data\"" }]
                    }
                ],
            }),
        );
        assert!(response.get("error").is_none(), "{response}");
        let text = std::fs::read_to_string(root.join("modules/system.nix")).unwrap();
        assert!(text.contains("/mnt/new"), "{text}");
        assert!(text.contains("label = \"data\";"), "{text}");
        assert!(!text.contains("/mnt/data"), "{text}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.20.7
    #[test]
    fn mounts_save_rejects_a_protected_mountpoint() {
        let (root, mut session) = mounts_root("mounts-protected");
        let response = call(
            &mut session,
            "mounts.save",
            json!({
                "path": "demo.mounts",
                "rows": [{
                    "mountpoint": "/nix/store",
                    "device": "/dev/sdc1",
                    "fsType": "ext4",
                    "options": [],
                    "optionsPresent": true
                }],
            }),
        );
        assert_eq!(response["error"]["code"], -32011);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("protected path"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.20.8
    #[test]
    fn mounts_save_rejects_a_duplicate_mountpoint() {
        let (root, mut session) = mounts_root("mounts-duplicate");
        let row = json!({
            "mountpoint": "/mnt/same",
            "device": "/dev/sdc1",
            "fsType": "ext4",
            "options": [],
            "optionsPresent": true
        });
        let response = call(
            &mut session,
            "mounts.save",
            json!({"path": "demo.mounts", "rows": [row, row]}),
        );
        assert_eq!(response["error"]["code"], -32011);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("more than one mount"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.20.9
    #[test]
    fn mounts_save_adds_the_owner_mapping() {
        let (root, mut session) = mounts_root("mounts-owner");
        let response = call(
            &mut session,
            "mounts.save",
            json!({
                "path": "demo.mounts",
                "rows": [{
                    "mountpoint": "/mnt/vfat",
                    "device": "/dev/sdc1",
                    "fsType": "vfat",
                    "options": ["umask=0022"],
                    "optionsPresent": true
                }],
            }),
        );
        assert!(response.get("error").is_none(), "{response}");
        let text = std::fs::read_to_string(root.join("modules/system.nix")).unwrap();
        assert!(text.contains("uid="), "{text}");
        assert!(text.contains("gid="), "{text}");
        assert!(text.contains("umask=0022"), "{text}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.20.10
    #[test]
    fn mounts_migrate_returns_the_quoted_script() {
        let (root, mut session) = mounts_root("mounts-migrate");
        let response = call(
            &mut session,
            "mounts.migrate",
            json!({
                "mountpoint": "/mnt/data",
                "device": "/dev/sdc1",
                "options": ["rw"],
            }),
        );
        assert!(response.get("error").is_none(), "{response}");
        let command = response["result"]["command"].as_str().unwrap();
        assert!(command.starts_with("sh -c "), "{command}");
        assert!(command.contains("/mnt/data"), "{command}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.22.1
    #[test]
    fn secureboot_status_returns_state_and_stage() {
        let response = call(&mut None, "secureboot.status", json!({}));
        assert!(response["result"]["state"].is_object());
        assert!(response["result"]["stage"]["title"].as_str().is_some());
        assert!(response["result"]["stage"]["detail"].as_str().is_some());
    }

    // INVENTORY: rpc.22.2
    #[test]
    fn secureboot_status_uses_the_configured_flag() {
        let initial = call(&mut None, "secureboot.status", json!({"configured": false}));
        let configured = call(&mut None, "secureboot.status", json!({"configured": true}));
        let initial_title = initial["result"]["stage"]["title"].as_str().unwrap();
        let configured_title = configured["result"]["stage"]["title"].as_str().unwrap();
        if initial_title == "Write configuration" {
            assert_ne!(configured_title, initial_title);
        } else {
            assert!(!configured_title.is_empty());
        }
    }

    // INVENTORY: rpc.22.3
    #[test]
    fn secureboot_config_returns_the_lanzaboote_block() {
        let response = call(&mut None, "secureboot.config", json!({}));
        let block = response["result"]["block"].as_str().unwrap();
        assert!(block.contains("lanzaboote"), "{block}");
        assert!(block.contains("boot.loader.systemd-boot.enable"), "{block}");
        assert!(block.contains("boot.lanzaboote.pkiBundle"), "{block}");
    }

    fn secureboot_file(body: &str) -> (PathBuf, Option<SettingsSession>, String) {
        let (root, session) =
            session_with("secureboot-write", &[("modules/system.nix", &menu(body))]);
        let file = root.join("modules/system.nix").display().to_string();
        (root, session, file)
    }

    // INVENTORY: rpc.22.4
    #[test]
    fn secureboot_write_config_inserts_only_missing_assignments() {
        let (root, mut session, file) = secureboot_file(
            "  /* @option widget = \"switch\"; */\n  boot.loader.systemd-boot.enable = true;",
        );
        let response = call(
            &mut session,
            "secureboot.writeConfig",
            json!({"file": file}),
        );
        let written = response["result"]["written"].as_array().unwrap();
        assert!(!written.is_empty());
        assert!(written.iter().all(|line| !line
            .as_str()
            .unwrap()
            .contains("systemd-boot.enable = true")));
        let text = std::fs::read_to_string(root.join("modules/system.nix")).unwrap();
        assert_eq!(text.matches("systemd-boot.enable").count(), 1, "{text}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.22.5
    #[test]
    fn secureboot_write_config_is_empty_when_every_assignment_exists() {
        let (root, mut session, file) = secureboot_file(
            "  /* @option widget = \"list\"; */\n  imports = [ ];\n  /* @option widget = \"switch\"; */\n  boot.loader.systemd-boot.enable = false;\n  /* @option widget = \"switch\"; */\n  boot.loader.grub.enable = false;\n  /* @option widget = \"path\"; */\n  boot.lanzaboote.pkiBundle = \"/var/lib/sbctl\";\n  /* @option widget = \"list\"; */\n  environment.systemPackages = [ ];",
        );
        let before = std::fs::read_to_string(root.join("modules/system.nix")).unwrap();
        let response = call(
            &mut session,
            "secureboot.writeConfig",
            json!({"file": file}),
        );
        assert!(response["result"]["written"].as_array().unwrap().is_empty());
        assert_eq!(
            std::fs::read_to_string(root.join("modules/system.nix")).unwrap(),
            before
        );
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.22.6
    #[test]
    fn secureboot_write_config_refuses_an_outside_file() {
        let (root, mut session, _file) = secureboot_file("  networking.hostName = \"vm\";");
        let response = call(
            &mut session,
            "secureboot.writeConfig",
            json!({"file": "/etc/nixos/configuration.nix"}),
        );
        assert_eq!(response["error"]["code"], -32012);
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("outside the configuration root"));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.23.1
    #[test]
    fn file_templates_list_every_template_field() {
        let (root, mut session) = root("templates", "  demo.value = \"x\";");
        std::fs::create_dir_all(root.join("templates")).unwrap();
        std::fs::write(
            root.join("templates/_one.nix"),
            "/* @template label = \"One\"; kind = \"nixos\"; filename = \"one.nix\"; output = \"modules\"; */\n{ ... }: { }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("templates/_two.nix"),
            "/* @template label = \"Two\"; kind = \"raw\"; filename = \"two.nix\"; output = \"modules\"; */\n{ ... }: { }\n",
        )
        .unwrap();
        let response = call(&mut session, "file.templates", json!({}));
        let templates = response["result"].as_array().unwrap();
        assert!(!templates.is_empty());
        for (index, template) in templates.iter().enumerate() {
            assert_eq!(template["index"], index);
            for field in ["label", "kind", "filename", "output", "placeholders"] {
                assert!(template.get(field).is_some(), "missing {field}");
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.23.2
    #[test]
    fn file_add_defaults_to_the_nixos_template() {
        let (root, mut session) = root("file-default", "  demo.value = \"x\";");
        let response = call(&mut session, "file.add", json!({"path": "modules/new.nix"}));
        assert!(response.get("error").is_none(), "{response}");
        let text = std::fs::read_to_string(root.join("modules/new.nix")).unwrap();
        assert!(text.contains("/* @menu"), "{text}");
        assert!(text.contains("flake.modules.nixos.new"), "{text}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.23.7
    #[test]
    fn file_read_and_write_stay_on_nix_files_inside_the_root() {
        let (root, mut session) = session_with(
            "file-editor",
            &[
                ("modules/a.nix", &menu("  demo.value = \"x\";")),
                ("modules/a.txt", "plain\n"),
            ],
        );
        let nix = root.join("modules/a.nix").display().to_string();
        let text = call(&mut session, "file.read", json!({"path": nix}));
        assert!(text["result"]["text"].as_str().unwrap().contains("@menu"));
        call(
            &mut session,
            "file.write",
            json!({"path": nix, "text": menu("  demo.value = \"y\";")}),
        );
        let txt = root.join("modules/a.txt").display().to_string();
        let read = call(&mut session, "file.read", json!({"path": txt}));
        assert_eq!(read["error"]["code"], -32012);
        assert!(read["error"]["message"]
            .as_str()
            .unwrap()
            .contains("only opens .nix files"));
        let write = call(
            &mut session,
            "file.write",
            json!({"path": txt, "text": "changed"}),
        );
        assert_eq!(write["error"]["code"], -32012);
        assert!(write["error"]["message"]
            .as_str()
            .unwrap()
            .contains("only writes .nix files"));
        let outside = call(&mut session, "file.read", json!({"path": "/etc/passwd"}));
        assert!(outside.get("error").is_some());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.24.3
    #[test]
    fn catalog_and_menu_helpers_dispatch() {
        let (root, mut session) = root("dispatch-catalog", "  demo.value = \"x\";");
        for (method, params) in [
            ("grid.metadata", json!({})),
            ("menu.providers", json!({})),
            ("menu.fieldHelp", json!({"name": "no-such-field"})),
        ] {
            let response = call(&mut session, method, params);
            assert_eq!(
                response["error"]["code"],
                Value::Null,
                "{method}: {response}"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.24.4
    #[test]
    fn preview_icon_methods_dispatch() {
        let (root, mut session) = session_with(
            "preview-icons",
            &[(
                "modules/system.nix",
                &menu("  /* @option widget = \"table-list\"; columns = [ \"name\" \"icon\" ]; columnTypes = [ \"str\" \"icon\" ]; iconDir = \"./icons\"; */\n  demo.icons = [ { name = \"one\"; icon = \"./icons/one.png\"; } ];"),
            )],
        );
        std::fs::create_dir_all(root.join("modules/icons")).unwrap();
        std::fs::write(root.join("modules/icons/one.png"), b"icon").unwrap();
        let copied = call(
            &mut session,
            "preview.copyIcon",
            json!({"path": "demo.icons", "name": "one.png"}),
        );
        assert!(copied.get("error").is_none(), "{copied}");
        let name = copied["result"]["name"].as_str().unwrap().to_string();
        assert!(root.join("modules/icons").join(&name).is_file());
        let deleted = call(
            &mut session,
            "preview.deleteIcon",
            json!({"path": "demo.icons", "name": name}),
        );
        assert!(deleted.get("error").is_none(), "{deleted}");
        assert!(!root.join("modules/icons").join(&name).exists());
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.24.6
    #[test]
    fn mounts_methods_dispatch() {
        let (root, mut session) = mounts_root("dispatch-mounts");
        let candidates = call(&mut session, "mounts.candidates", json!({}));
        assert!(candidates.get("error").is_none(), "{candidates}");
        assert!(candidates["result"]["partitions"].is_array());
        assert!(candidates["result"]["overview"].is_array());
        let rows = call(&mut session, "mounts.rows", json!({"path": "demo.mounts"}));
        assert!(rows.get("error").is_none(), "{rows}");
        let mkfs = call(
            &mut session,
            "mounts.mkfs",
            json!({"fsType": "ext4", "device": "/dev/sdb1"}),
        );
        assert!(mkfs.get("error").is_none(), "{mkfs}");
        let saved = call(
            &mut session,
            "mounts.save",
            json!({
                "path": "demo.mounts",
                "rows": [{
                    "mountpoint": "/mnt/dispatch",
                    "device": "/dev/sdc1",
                    "fsType": "ext4",
                    "options": [],
                    "optionsPresent": true
                }],
            }),
        );
        assert!(saved.get("error").is_none(), "{saved}");
        let migrate = call(
            &mut session,
            "mounts.migrate",
            json!({"mountpoint": "/mnt/dispatch", "device": "/dev/sdc1", "options": []}),
        );
        assert!(migrate.get("error").is_none(), "{migrate}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.4.1
    #[test]
    fn save_progress_writes_each_distinct_file_once() {
        let (root, mut session) = session_with(
            "save-progress",
            &[
                (
                    "modules/a.nix",
                    &menu("  /* @option widget = \"text\"; */\n  demo.a = \"one\";\n  /* @option widget = \"text\"; */\n  demo.extra = \"extra\";"),
                ),
                (
                    "modules/b.nix",
                    &menu("  /* @option widget = \"text\"; */\n  demo.b = \"two\";"),
                ),
            ],
        );
        for (path, value) in [
            ("demo.a", "\"changed-a\""),
            ("demo.extra", "\"changed-extra\""),
            ("demo.b", "\"changed-b\""),
        ] {
            call(
                &mut session,
                "control.set",
                json!({"path": path, "value": value}),
            );
        }
        let (response, notes) = call_with_progress(&mut session, "edits.apply", json!({}));
        assert_eq!(response["result"]["files"], 2);
        let lines: Vec<&str> = notes
            .iter()
            .filter(|note| note["params"]["job"] == "save")
            .filter_map(|note| note["params"]["line"].as_str())
            .collect();
        let writing: Vec<&&str> = lines
            .iter()
            .filter(|line| line.starts_with("Writing "))
            .collect();
        assert_eq!(writing.len(), 2, "{lines:?}");
        assert!(lines.contains(&"Wrote 2 file(s)"), "{lines:?}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.4.2
    #[test]
    fn save_with_no_staged_edits_reports_zero_files() {
        let (root, mut session) = root("save-empty", "  demo.value = \"x\";");
        let (response, notes) = call_with_progress(&mut session, "edits.apply", json!({}));
        assert_eq!(response["result"]["files"], 0);
        let lines: Vec<&str> = notes
            .iter()
            .filter_map(|note| note["params"]["line"].as_str())
            .collect();
        assert!(lines.contains(&"Wrote 0 file(s)"), "{lines:?}");
        assert!(!lines.iter().any(|line| line.starts_with("Writing ")));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.4.3
    #[test]
    fn apply_run_forwards_each_command_output_line() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let (root, mut session) = root(
            "apply-lines",
            "  /* @option widget = \"text\"; applyCommand = \"printf 'one\\\\ntwo\\\\n'\"; */\n  demo.value = \"before\";",
        );
        let (response, notes) = call_with_progress(
            &mut session,
            "apply.run",
            json!({"path": "demo.value", "value": "\"after\""}),
        );
        assert!(response.get("error").is_none(), "{response}");
        let lines: Vec<&str> = notes
            .iter()
            .filter(|note| note["params"]["job"] == "apply")
            .filter_map(|note| note["params"]["line"].as_str())
            .collect();
        assert!(lines.contains(&"one"), "{lines:?}");
        assert!(lines.contains(&"two"), "{lines:?}");
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.4.4
    #[test]
    fn a_failed_apply_run_never_reports_a_writing_line() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let (root, mut session) = root(
            "apply-failure",
            "  /* @option widget = \"text\"; applyCommand = \"exit 1\"; */\n  demo.value = \"before\";",
        );
        let (response, notes) = call_with_progress(
            &mut session,
            "apply.run",
            json!({"path": "demo.value", "value": "\"after\""}),
        );
        assert_eq!(response["error"]["code"], -32012);
        assert!(!notes.iter().any(|note| note["params"]["line"]
            .as_str()
            .unwrap_or_default()
            .starts_with("Writing ")));
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.25.1
    #[test]
    fn a_session_method_without_open_returns_minus_32000() {
        let response = call(&mut None, "page.list", json!({}));
        assert_eq!(response["error"]["code"], -32000);
        assert_eq!(response["error"]["message"], "no open session");
    }

    // INVENTORY: rpc.25.2
    #[test]
    fn scan_and_required_path_failures_use_minus_32010() {
        let empty = call(&mut None, "session.open", json!({"root": ""}));
        assert_eq!(empty["error"]["code"], -32010);
        let missing = call(
            &mut None,
            "session.open",
            json!({"root": "/tmp/nix-web-gui-does-not-exist"}),
        );
        assert_eq!(missing["error"]["code"], -32010);
    }

    // INVENTORY: rpc.25.3
    #[test]
    fn unknown_paths_pages_and_media_use_minus_32011() {
        let (root, mut session) = media_session("codes-32011", "");
        let path = call(
            &mut session,
            "control.get",
            json!({"path": "services.nope.missing"}),
        );
        assert_eq!(path["error"]["code"], -32011);
        let page = call(
            &mut session,
            "page.describe",
            json!({"file": "/tmp/not-a-page.nix"}),
        );
        assert_eq!(page["error"]["code"], -32011);
        let media = call(
            &mut session,
            "preview.list",
            json!({"path": "services.nope.missing"}),
        );
        assert_eq!(media["error"]["code"], -32011);
        let _ = std::fs::remove_dir_all(root);
    }

    // INVENTORY: rpc.25.4
    #[test]
    fn edit_git_apply_config_structure_and_secureboot_failures_use_minus_32012() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let home = config_home("codes-32012", None);
        let _xdg = EnvVar::set("XDG_CONFIG_HOME", &home);

        let (edit_root, mut session) = two_file_root("codes-32012-edit");
        call(
            &mut session,
            "control.set",
            json!({"path": "demo.a", "value": "{ broken = ; }"}),
        );
        let invalid = call(&mut session, "edits.apply", json!({}));
        assert_eq!(invalid["error"]["code"], -32012);
        let _ = std::fs::remove_dir_all(edit_root);

        let dir = fresh("codes-32012-git");
        let mut session = git_session(&dir);
        let git = call(&mut session, "git.status", json!({}));
        assert_eq!(git["error"]["code"], -32012);
        let _ = std::fs::remove_dir_all(dir);

        let (root, mut session) = root("codes-32012-apply", "  demo.value = \"x\";");
        let apply = call(
            &mut session,
            "apply.run",
            json!({"path": "demo.value", "value": "1"}),
        );
        assert_eq!(apply["error"]["code"], -32012);
        let config = call(&mut session, "config.set", json!({"live_apply": "yes"}));
        assert_eq!(config["error"]["code"], -32012);
        call(
            &mut session,
            "control.set",
            json!({"path": "demo.value", "value": "\"y\""}),
        );
        let structure = call(
            &mut session,
            "structure.add",
            json!({"path": "demo.value", "key": "row"}),
        );
        assert_eq!(structure["error"]["code"], -32012);
        let (root_secure, mut secure, file) = secureboot_file("  networking.hostName = \"vm\";");
        let secure = call(
            &mut secure,
            "secureboot.writeConfig",
            json!({"file": "/etc/nixos/configuration.nix"}),
        );
        assert_eq!(secure["error"]["code"], -32012);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(root_secure);
        let _ = file;
        let _ = std::fs::remove_dir_all(home);
    }

    // INVENTORY: rpc.25.5
    #[test]
    fn a_failed_rescan_after_reload_or_discard_uses_minus_32013() {
        let (root, mut session) = root("codes-32013", "  demo.value = \"x\";");
        std::fs::remove_dir_all(&root).unwrap();
        let reload = call(&mut session, "session.reload", json!({}));
        assert_eq!(reload["error"]["code"], -32013);
        let discard = call(&mut session, "session.discard", json!({}));
        assert_eq!(discard["error"]["code"], -32013);
    }

    // INVENTORY: rpc.25.6
    #[test]
    fn an_unknown_method_uses_minus_32601() {
        let response = call(&mut None, "definitely.not.a.method", json!({}));
        assert_eq!(response["error"]["code"], -32601);
    }

    // INVENTORY: rpc.25.8
    #[test]
    fn every_error_response_keeps_the_request_id() {
        let request =
            json!({"jsonrpc": "2.0", "id": 77, "method": "definitely.not.a.method", "params": {}});
        let response = handle_with_progress(&mut None, &request, &mut |_| {});
        assert_eq!(response["id"], 77);
        let request = json!({"jsonrpc": "2.0", "id": 77, "method": "page.list", "params": {}});
        let response = handle_with_progress(&mut None, &request, &mut |_| {});
        assert_eq!(response["id"], 77);
        let request =
            json!({"jsonrpc": "2.0", "id": 77, "method": "session.open", "params": {"root": ""}});
        let response = handle_with_progress(&mut None, &request, &mut |_| {});
        assert_eq!(response["id"], 77);
    }
}
