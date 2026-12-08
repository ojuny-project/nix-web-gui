use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(name = "nix-web-gui", version, about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    Serve(ServeArgs),
    Popout(PopoutArgs),
    Worker,
}

#[derive(Args, Debug, Clone)]
pub struct ServeArgs {
    #[arg(long, default_value = "127.0.0.1:8787")]
    pub listen: SocketAddr,
    #[arg(long)]
    pub static_dir: Option<PathBuf>,
    #[arg(long)]
    pub theme_file: Option<PathBuf>,
    #[arg(long)]
    pub flake: Option<PathBuf>,
    #[arg(long)]
    pub page: Option<String>,
    #[arg(long, default_value = "nix-web-gui")]
    pub pam_service: String,
    #[arg(long)]
    pub allowed_group: Vec<String>,
    #[arg(long)]
    pub dev_auth: bool,
    #[arg(long)]
    pub dev_password: Option<String>,
    #[arg(long, default_value_t = 43_200)]
    pub session_ttl_secs: u64,
    #[arg(long, default_value_t = 16)]
    pub max_sessions: usize,
    #[arg(long)]
    pub secure_cookie: bool,
    #[arg(long)]
    pub terminald_socket: Option<PathBuf>,
}

#[derive(Args, Debug, Clone)]
pub struct PopoutArgs {
    #[arg(long)]
    pub flake: Option<PathBuf>,
    #[arg(long)]
    pub page: Option<String>,
    #[arg(long)]
    pub port: Option<u16>,
}

#[derive(Clone, Debug)]
pub struct AppConfig {
    pub listen: SocketAddr,
    pub static_dir: PathBuf,
    pub theme_file: PathBuf,
    pub flake: Option<String>,
    pub startup_page: Option<String>,
    pub pam_service: String,
    pub allowed_groups: Vec<String>,
    pub dev_auth: bool,
    pub dev_password: Option<String>,
    pub session_ttl: Duration,
    pub max_sessions: usize,
    pub secure_cookie: bool,
    pub terminald_socket: Option<PathBuf>,
}

impl ServeArgs {
    pub fn into_config(self) -> AppConfig {
        AppConfig {
            listen: self.listen,
            static_dir: self.static_dir.unwrap_or_else(default_static_dir),
            theme_file: self.theme_file.unwrap_or_else(default_theme_file),
            flake: self.flake.map(|path| path.display().to_string()),
            startup_page: self.page,
            pam_service: self.pam_service,
            allowed_groups: self.allowed_group,
            dev_auth: self.dev_auth,
            dev_password: self.dev_password,
            session_ttl: Duration::from_secs(self.session_ttl_secs),
            max_sessions: self.max_sessions,
            secure_cookie: self.secure_cookie,
            terminald_socket: self.terminald_socket,
        }
    }
}

fn default_static_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("NIX_WEB_GUI_STATIC_DIR") {
        return PathBuf::from(path);
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../frontend/dist")
}

fn default_theme_file() -> PathBuf {
    if let Some(path) = std::env::var_os("NIX_WEB_GUI_THEME_FILE") {
        return PathBuf::from(path);
    }
    PathBuf::from("/etc/nix-web-gui/theme")
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn serve(args: &[&str]) -> ServeArgs {
        let argv = std::iter::once("nix-web-gui")
            .chain(std::iter::once("serve"))
            .chain(args.iter().copied());
        let cli = Cli::try_parse_from(argv).unwrap();
        match cli.command {
            Command::Serve(args) => args,
            _ => panic!("expected serve"),
        }
    }

    fn help(args: &[&str]) -> String {
        let argv = std::iter::once("nix-web-gui").chain(args.iter().copied());
        Cli::try_parse_from(argv).unwrap_err().to_string()
    }

    // INVENTORY: flake.10.1
    #[test]
    fn the_server_default_features_include_ojuny_widgets() {
        assert!(cfg!(feature = "ojuny-widgets"));
    }

    // INVENTORY: cli.2.1
    #[test]
    fn help_shows_the_listen_default() {
        assert!(help(&["serve", "--help"]).contains("[default: 127.0.0.1:8787]"));
    }

    // INVENTORY: cli.2.2
    #[test]
    fn listen_overrides_the_default() {
        let config = serve(&["--listen", "0.0.0.0:9000"]).into_config();
        assert_eq!(config.listen.to_string(), "0.0.0.0:9000");
    }

    // INVENTORY: cli.2.3
    #[test]
    fn static_dir_flag_wins() {
        let config = serve(&["--static-dir", "/tmp/nwg-static"]).into_config();
        assert_eq!(config.static_dir, PathBuf::from("/tmp/nwg-static"));
    }

    // INVENTORY: cli.2.5
    #[test]
    fn an_invalid_listen_address_is_rejected() {
        let argv = ["nix-web-gui", "serve", "--listen", "nope"];
        let error = Cli::try_parse_from(argv).unwrap_err().to_string();
        assert!(error.contains("invalid socket address syntax"), "{error}");
    }

    // INVENTORY: cli.3.1
    #[test]
    fn theme_file_defaults() {
        std::env::remove_var("NIX_WEB_GUI_THEME_FILE");
        let config = serve(&[]).into_config();
        assert_eq!(config.theme_file, PathBuf::from("/etc/nix-web-gui/theme"));
    }

    // INVENTORY: cli.3.5
    #[test]
    fn flake_keeps_the_literal_text() {
        let config = serve(&["--flake", "/tmp/my flakes/dendrite"]).into_config();
        assert_eq!(config.flake.as_deref(), Some("/tmp/my flakes/dendrite"));
    }

    // INVENTORY: cli.4.1
    #[test]
    fn help_shows_the_pam_service_default() {
        assert!(help(&["serve", "--help"]).contains("[default: nix-web-gui]"));
    }

    // INVENTORY: cli.4.3
    #[test]
    fn allowed_group_is_repeatable() {
        let config = serve(&["--allowed-group", "wheel", "--allowed-group", "users"]).into_config();
        assert_eq!(config.allowed_groups, ["wheel", "users"]);
    }

    // INVENTORY: cli.4.4
    #[test]
    fn allowed_group_defaults_empty() {
        assert!(serve(&[]).into_config().allowed_groups.is_empty());
    }

    // INVENTORY: cli.6.1
    #[test]
    fn help_shows_the_session_ttl_default() {
        assert!(help(&["serve", "--help"]).contains("[default: 43200]"));
    }

    // INVENTORY: cli.6.2
    #[test]
    fn help_shows_the_max_sessions_default() {
        assert!(help(&["serve", "--help"]).contains("[default: 16]"));
    }

    // INVENTORY: cli.6.3
    #[test]
    fn secure_cookie_defaults_false() {
        assert!(!serve(&[]).into_config().secure_cookie);
    }

    // INVENTORY: cli.6.4
    #[test]
    fn session_flags_override_defaults() {
        let config = serve(&[
            "--session-ttl-secs",
            "60",
            "--max-sessions",
            "2",
            "--secure-cookie",
        ])
        .into_config();
        assert_eq!(config.session_ttl, Duration::from_secs(60));
        assert_eq!(config.max_sessions, 2);
        assert!(config.secure_cookie);
    }
}
