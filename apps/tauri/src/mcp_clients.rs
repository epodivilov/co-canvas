use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpClientKind {
    ClaudeDesktop,
    ClaudeCode,
    Cursor,
    Codex,
}

#[derive(Clone, Debug, Serialize)]
pub struct McpClientConfig {
    pub kind: McpClientKind,
    pub state: &'static str,
    pub config_path: PathBuf,
    pub instructions: String,
    pub config_snippet: String,
}

pub fn inspect_user_mcp_clients(bridge: &Path) -> io::Result<Vec<McpClientConfig>> {
    let home = dirs::home_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "home directory unavailable"))?;
    Ok(inspect(&home, bridge))
}

fn inspect(home: &Path, bridge: &Path) -> Vec<McpClientConfig> {
    [
        (McpClientKind::ClaudeDesktop, home.join("Library/Application Support/Claude/claude_desktop_config.json"), "Claude Desktop"),
        (McpClientKind::ClaudeCode, home.join(".claude.json"), "Claude Code"),
        (McpClientKind::Cursor, home.join(".cursor/mcp.json"), "Cursor"),
        (McpClientKind::Codex, home.join(".codex/config.toml"), "Codex"),
    ].into_iter().map(|(kind, path, name)| {
        let state = match fs::read_to_string(&path) {
            Ok(text) => classify(&text, kind, bridge),
            Err(e) if e.kind() == io::ErrorKind::NotFound => "missing",
            Err(_) => "unreadable",
        };
        let config_snippet = snippet(kind, bridge);
        McpClientConfig { kind, state, config_path: path, config_snippet,
            instructions: format!("{name}: configuration state is {state}. This checks configuration only; restart or reload the client after installation.") }
    }).collect()
}

fn owned(command: &str) -> bool {
    Path::new(command)
        .file_name()
        .is_some_and(|name| name == "co-canvas-mcp")
}

fn owned_key<'a>(entries: impl Iterator<Item = (&'a str, &'a str)>) -> io::Result<Option<String>> {
    let mut old = None;
    for (key, command) in entries {
        if owned(command) {
            if old.is_some() {
                return Err(io::Error::other(
                    "multiple co-canvas installations found; update configuration manually",
                ));
            }
            old = Some(key.to_owned());
        }
    }
    Ok(old)
}

fn classify(text: &str, kind: McpClientKind, bridge: &Path) -> &'static str {
    let servers: serde_json::Value = if kind == McpClientKind::Codex {
        let Ok(doc) = text.parse::<toml::Value>() else {
            return "invalid";
        };
        match doc.get("mcp_servers") {
            Some(table) if table.is_table() => serde_json::to_value(table).unwrap_or_default(),
            Some(_) => return "invalid",
            None => return "missing",
        }
    } else {
        let Ok(doc) = serde_json::from_str::<serde_json::Value>(text) else {
            return "invalid";
        };
        if !doc.is_object() {
            return "invalid";
        }
        match doc.get("mcpServers") {
            Some(table) if table.is_object() => table.clone(),
            Some(_) => return "invalid",
            None => return "missing",
        }
    };
    let mut other = false;
    let mut matching = false;
    for entry in servers
        .as_object()
        .into_iter()
        .flat_map(|table| table.values())
    {
        if let Some(command) = entry.get("command").and_then(|v| v.as_str())
            && owned(command)
        {
            if Path::new(command) == bridge
                && entry
                    .get("args")
                    .is_none_or(|args| args.as_array().is_some_and(|a| a.is_empty()))
            {
                matching = true;
            } else {
                other = true;
            }
        }
    }
    if other {
        "configured_for_other_profile"
    } else if matching {
        "configured_for_profile"
    } else {
        "missing"
    }
}

fn snippet(kind: McpClientKind, bridge: &Path) -> String {
    let command = bridge.to_string_lossy().into_owned();
    if kind == McpClientKind::Codex {
        let mut doc = toml_edit::DocumentMut::new();
        doc["mcp_servers"]["co-canvas"]["command"] = toml_edit::value(command);
        doc["mcp_servers"]["co-canvas"]["args"] = toml_edit::value(toml_edit::Array::new());
        doc.to_string()
    } else {
        serde_json::to_string_pretty(
            &serde_json::json!({"mcpServers": {"co-canvas": {"command": command, "args": []}}}),
        )
        .unwrap()
    }
}

pub fn install_mcp_client(config: &McpClientConfig) -> io::Result<()> {
    let path =
        if fs::symlink_metadata(&config.config_path).is_ok_and(|m| m.file_type().is_symlink()) {
            fs::canonicalize(&config.config_path)?
        } else {
            config.config_path.clone()
        };
    let (original, existed) = match fs::read_to_string(&path) {
        Ok(text) => (text, true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (String::new(), false),
        Err(e) => return Err(e),
    };
    let bridge = if config.kind == McpClientKind::Codex {
        let expected = config
            .config_snippet
            .parse::<toml::Value>()
            .map_err(io::Error::other)?;
        expected["mcp_servers"]["co-canvas"]["command"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing bridge command"))?
            .to_owned()
    } else {
        let expected: serde_json::Value =
            serde_json::from_str(&config.config_snippet).map_err(io::Error::other)?;
        expected["mcpServers"]["co-canvas"]["command"]
            .as_str()
            .ok_or_else(|| io::Error::other("missing bridge command"))?
            .to_owned()
    };
    if existed && classify(&original, config.kind, Path::new(&bridge)) == "configured_for_profile" {
        return Ok(());
    }
    let updated = if config.kind == McpClientKind::Codex {
        let mut doc = original
            .parse::<toml_edit::DocumentMut>()
            .map_err(io::Error::other)?;
        let expected = config
            .config_snippet
            .parse::<toml_edit::DocumentMut>()
            .map_err(io::Error::other)?;
        if doc.get("mcp_servers").is_none() {
            doc["mcp_servers"] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        let servers = doc["mcp_servers"]
            .as_table_like_mut()
            .ok_or_else(|| io::Error::other("mcp_servers must be a table"))?;
        let owned_key = owned_key(servers.iter().filter_map(|(key, item)| {
            item.get("command")
                .and_then(|v| v.as_str())
                .map(|command| (key, command))
        }))?;
        let mut key = owned_key.clone().unwrap_or_else(|| "co-canvas".into());
        let mut suffix = 2;
        while owned_key.is_none() && servers.contains_key(&key) {
            key = format!("co-canvas-{suffix}");
            suffix += 1;
        }
        let entry = &expected["mcp_servers"]["co-canvas"];
        if let Some(existing) = servers.get_mut(&key) {
            let table = existing
                .as_table_like_mut()
                .ok_or_else(|| io::Error::other("server must be a table"))?;
            for field in ["command", "args"] {
                let mut next = entry[field].clone();
                if let (Some(old), Some(value)) = (
                    table.get(field).and_then(|item| item.as_value()),
                    next.as_value_mut(),
                ) {
                    *value.decor_mut() = old.decor().clone();
                }
                table.insert(field, next);
            }
        } else {
            servers.insert(&key, entry.clone());
        }
        doc.to_string()
    } else {
        let mut doc: serde_json::Value = if existed {
            serde_json::from_str(&original).map_err(io::Error::other)?
        } else {
            serde_json::json!({})
        };
        let root = doc
            .as_object_mut()
            .ok_or_else(|| io::Error::other("configuration must be an object"))?;
        let servers = root
            .entry("mcpServers")
            .or_insert_with(|| serde_json::json!({}))
            .as_object_mut()
            .ok_or_else(|| io::Error::other("mcpServers must be an object"))?;
        let expected: serde_json::Value =
            serde_json::from_str(&config.config_snippet).map_err(io::Error::other)?;
        let entry = &expected["mcpServers"]["co-canvas"];
        let owned_key = owned_key(servers.iter().filter_map(|(key, entry)| {
            entry
                .get("command")
                .and_then(|v| v.as_str())
                .map(|command| (key.as_str(), command))
        }))?;
        let mut key = owned_key.clone().unwrap_or_else(|| "co-canvas".into());
        let mut suffix = 2;
        while owned_key.is_none() && servers.contains_key(&key) {
            key = format!("co-canvas-{suffix}");
            suffix += 1;
        }
        if let Some(existing) = servers.get_mut(&key) {
            let object = existing
                .as_object_mut()
                .ok_or_else(|| io::Error::other("server must be an object"))?;
            for field in ["command", "args"] {
                object.insert(field.into(), entry[field].clone());
            }
        } else {
            servers.insert(key, entry.clone());
        }
        serde_json::to_string_pretty(&doc).map_err(io::Error::other)? + "\n"
    };
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing configuration directory"))?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    if let Ok(metadata) = fs::metadata(&path) {
        temporary
            .as_file()
            .set_permissions(metadata.permissions())?;
    }
    temporary.write_all(updated.as_bytes())?;
    temporary.as_file().sync_all()?;
    if fs::read_to_string(&path).ok().as_deref()
        != if existed {
            Some(original.as_str())
        } else {
            None
        }
    {
        return Err(io::Error::other(
            "configuration changed during installation; try again",
        ));
    }
    temporary.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflicting_installation_takes_precedence_over_matching_entries() {
        let bridge = Path::new("/new/co-canvas-mcp");
        for (entries, expected) in [
            (
                r#""a":{"command":"/new/co-canvas-mcp"}"#,
                "configured_for_profile",
            ),
            (
                r#""a":{"command":"/new/co-canvas-mcp"},"b":{"command":"/new/co-canvas-mcp"}"#,
                "configured_for_profile",
            ),
            (
                r#""a":{"command":"/new/co-canvas-mcp"},"b":{"command":"/old/co-canvas-mcp"}"#,
                "configured_for_other_profile",
            ),
            (
                r#""a":{"command":"/new/co-canvas-mcp","args":["extra"]}"#,
                "configured_for_other_profile",
            ),
            (r#""a":{"command":"/unrelated"}"#, "missing"),
        ] {
            let text = format!(r#"{{"mcpServers":{{{entries}}}}}"#);
            assert_eq!(classify(&text, McpClientKind::Cursor, bridge), expected);
        }
    }

    #[test]
    fn install_preserves_other_servers_and_rejects_invalid_configs() {
        for kind in [
            McpClientKind::ClaudeDesktop,
            McpClientKind::ClaudeCode,
            McpClientKind::Cursor,
            McpClientKind::Codex,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config");
            let bridge =
                Path::new("/Applications/Co-canvas.app/Contents/Resources/bin/co-canvas-mcp");
            let original = if kind == McpClientKind::Codex {
                "# preserve\n[mcp_servers.co-canvas]\ncommand = 'other'\n"
            } else {
                "{\"theme\":\"dark\",\"mcpServers\":{\"co-canvas\":{\"command\":\"other\"}}}"
            };
            fs::write(&path, original).unwrap();
            let config = McpClientConfig {
                kind,
                state: "missing",
                config_path: path.clone(),
                instructions: String::new(),
                config_snippet: snippet(kind, bridge),
            };
            install_mcp_client(&config).unwrap();
            let installed = fs::read_to_string(&path).unwrap();
            assert!(installed.contains("other"));
            assert_eq!(classify(&installed, kind, bridge), "configured_for_profile");
            install_mcp_client(&config).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), installed);
            fs::write(&path, "invalid{").unwrap();
            assert!(install_mcp_client(&config).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), "invalid{");
        }
    }

    #[test]
    fn moved_bundle_updates_one_owned_entry_and_refuses_ambiguity() {
        for kind in [McpClientKind::Cursor, McpClientKind::Codex] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config");
            let bridge = Path::new("/new/Co-canvas.app/Contents/Resources/bin/co-canvas-mcp");
            let config = McpClientConfig {
                kind,
                state: "missing",
                config_path: path.clone(),
                instructions: String::new(),
                config_snippet: snippet(kind, bridge),
            };
            let original = if kind == McpClientKind::Codex {
                "# retained\n[mcp_servers.whiteboard]\ncommand = '/old/co-canvas-mcp'\nargs = []\ntimeout = 20\n"
            } else {
                r#"{"mcpServers":{"whiteboard":{"command":"/old/co-canvas-mcp","args":[],"timeout":20}}}"#
            };
            fs::write(&path, original).unwrap();
            install_mcp_client(&config).unwrap();
            let installed = fs::read_to_string(&path).unwrap();
            assert!(installed.contains("whiteboard"));
            assert!(installed.contains("timeout"));
            assert!(!installed.contains("/old/co-canvas-mcp"));
            assert_eq!(classify(&installed, kind, bridge), "configured_for_profile");
            assert!(!installed.contains("co-canvas-2"));

            let ambiguous = if kind == McpClientKind::Codex {
                "[mcp_servers.a]\ncommand = '/one/co-canvas-mcp'\n[mcp_servers.b]\ncommand = '/two/co-canvas-mcp'\n"
            } else {
                r#"{"mcpServers":{"a":{"command":"/one/co-canvas-mcp"},"b":{"command":"/two/co-canvas-mcp"}}}"#
            };
            fs::write(&path, ambiguous).unwrap();
            assert!(install_mcp_client(&config).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), ambiguous);
        }
    }
}
