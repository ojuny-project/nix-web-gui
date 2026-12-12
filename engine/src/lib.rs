#![recursion_limit = "256"]

//! Reusable settings engine for comment-driven Nix configuration frontends.
//!
//! This crate is the boundary shared with `nix-fleet-manager`. It owns the
//! scanner, model, metadata, value, edit, git, flake, authoring, preview,
//! catalog, and theme layers. It does not own HTTP, PAM, browser sessions, or
//! static assets. Those stay in the `server` crate.

pub mod api;
pub mod apply;
pub mod authoring;
pub mod catalog;
pub mod config;
pub mod flake;
pub mod git;
pub mod mounts;
pub mod paths;
pub mod plugins;
pub mod preview;
pub mod render;
pub mod secureboot;
pub mod server_modules;
pub mod session;
pub mod structure;
pub mod theme;
pub mod users;

/// Version of the request/response contract exposed to frontends.
pub const API_VERSION: u32 = 1;

#[cfg(test)]
mod tests {
    // INVENTORY: flake.10.2
    #[test]
    fn the_engine_feature_table_has_ojuny_widgets() {
        let manifest = include_str!("../Cargo.toml");
        assert!(manifest.contains("ojuny-widgets = [\"nix-settings-gui/ojuny-widgets\"]"));
    }
}
