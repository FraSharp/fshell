// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! What a command may touch: the handles a grant covers and the actions a
//! command asks for. The written form of a handle lives in
//! [`crate::capability_tag`].

use std::path::PathBuf;

/// A handle for capability-based resource access control.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, Hash)]
pub enum ResourceHandle {
    ReadDir(PathBuf),
    WriteDir(PathBuf),
    ReadFile(PathBuf),
    WriteFile(PathBuf),
    NetworkSocket(String), // Host/domain constraint
    NetworkAll,            // Full network access
    ReadEnv(String),
    WriteEnv(String),
    ProcessSpawn,
    ProcessSpawnPath(String),
}

/// What a command asks to do. The evaluator and the capability plan over a
/// lowered program both state their needs as these, so one refusal names one
/// action whichever syntax asked for it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub enum CapAction {
    ReadDir(PathBuf),
    WriteDir(PathBuf),
    ReadFile(PathBuf),
    WriteFile(PathBuf),
    /// A host name, or `any` for every host.
    Network(String),
    ReadEnv(String),
    WriteEnv(String),
    ProcessSpawn,
}

impl CapAction {
    pub fn to_resource_handle(&self) -> ResourceHandle {
        match self {
            CapAction::ReadDir(p) => ResourceHandle::ReadDir(p.clone()),
            CapAction::WriteDir(p) => ResourceHandle::WriteDir(p.clone()),
            CapAction::ReadFile(p) => ResourceHandle::ReadFile(p.clone()),
            CapAction::WriteFile(p) => ResourceHandle::WriteFile(p.clone()),
            CapAction::Network(host) => {
                if host == "any" {
                    ResourceHandle::NetworkAll
                } else {
                    ResourceHandle::NetworkSocket(host.clone())
                }
            }
            CapAction::ReadEnv(var) => ResourceHandle::ReadEnv(var.clone()),
            CapAction::WriteEnv(var) => ResourceHandle::WriteEnv(var.clone()),
            CapAction::ProcessSpawn => ResourceHandle::ProcessSpawn,
        }
    }

    pub fn format_result(&self, result: &str) -> String {
        match self {
            CapAction::ReadDir(p) => format!("ReadDir({:?}) -> {}", p, result),
            CapAction::WriteDir(p) => format!("WriteDir({:?}) -> {}", p, result),
            CapAction::ReadFile(p) => format!("ReadFile({:?}) -> {}", p, result),
            CapAction::WriteFile(p) => format!("WriteFile({:?}) -> {}", p, result),
            CapAction::Network(host) => format!("Network({}) -> {}", host, result),
            CapAction::ReadEnv(var) => format!("ReadEnv({}) -> {}", var, result),
            CapAction::WriteEnv(var) => format!("WriteEnv({}) -> {}", var, result),
            CapAction::ProcessSpawn => format!("ProcessSpawn -> {}", result),
        }
    }

    pub fn format_action(&self) -> String {
        match self {
            CapAction::ReadDir(p) => format!("ReadDir({:?})", p),
            CapAction::WriteDir(p) => format!("WriteDir({:?})", p),
            CapAction::ReadFile(p) => format!("ReadFile({:?})", p),
            CapAction::WriteFile(p) => format!("WriteFile({:?})", p),
            CapAction::Network(host) => format!("Network({})", host),
            CapAction::ReadEnv(var) => format!("ReadEnv({})", var),
            CapAction::WriteEnv(var) => format!("WriteEnv({})", var),
            CapAction::ProcessSpawn => "ProcessSpawn".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resource_handle_debug_output() {
        let h = ResourceHandle::NetworkSocket("example.com".to_string());
        let debug = format!("{:?}", h);
        assert!(debug.contains("NetworkSocket"));
        assert!(debug.contains("example.com"));
    }

    #[test]
    fn test_resource_handle_debug_read_dir() {
        let h = ResourceHandle::ReadDir("/tmp".into());
        let debug = format!("{:?}", h);
        assert!(debug.contains("ReadDir"));
        assert!(debug.contains("/tmp"));
    }

    #[test]
    fn test_resource_handle_equality() {
        assert_eq!(ResourceHandle::ProcessSpawn, ResourceHandle::ProcessSpawn);
        assert_eq!(ResourceHandle::NetworkAll, ResourceHandle::NetworkAll);
    }

    #[test]
    fn test_resource_handle_inequality() {
        assert_ne!(ResourceHandle::ProcessSpawn, ResourceHandle::NetworkAll);
        assert_ne!(
            ResourceHandle::ReadDir("/a".into()),
            ResourceHandle::ReadDir("/b".into())
        );
        assert_ne!(
            ResourceHandle::WriteDir("/a".into()),
            ResourceHandle::ReadDir("/a".into())
        );
    }

    #[test]
    fn test_resource_handle_env_variants() {
        let read = ResourceHandle::ReadEnv("PATH".to_string());
        let write = ResourceHandle::WriteEnv("PATH".to_string());
        assert_ne!(read, write);
        assert_eq!(read, ResourceHandle::ReadEnv("PATH".to_string()));
    }

    #[test]
    fn test_resource_handle_network_socket() {
        let a = ResourceHandle::NetworkSocket("api.example.com".to_string());
        let b = ResourceHandle::NetworkSocket("api.example.com".to_string());
        let c = ResourceHandle::NetworkSocket("other.example.com".to_string());
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
