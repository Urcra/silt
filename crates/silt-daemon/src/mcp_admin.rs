//! Settings' view of the MCP servers set up here, and its changes to them
//! (ADR 0224).

use crate::core::{Core, CoreError};
use crate::mcp_servers::{McpServer, McpServerView, secret_name, servers, set_servers};
use crate::protocol::BusEvent;

impl Core {
    pub(crate) fn mcp_servers_list(&self) -> Result<Vec<McpServerView>, CoreError> {
        Ok(servers(&self.data_dir)
            .into_iter()
            .map(|server| {
                let listed = self.mcp_clients.listed(&server.name);
                McpServerView {
                    sign_in: crate::mcp_oauth::sign_in_state(&self.data_dir, &server),
                    unavailable: crate::mcp_servers::unavailable(&server),
                    tools: listed.map(|listed| listed.tools),
                    listed_ms: listed.map(|listed| listed.at_ms),
                    server,
                }
            })
            .collect())
    }

    /// Adds `server`, or changes the one named `previous` into it.
    pub(crate) fn mcp_server_put(&mut self, server: McpServer, previous: Option<String>) -> Result<&'static str, CoreError> {
        let list = servers(&self.data_dir);
        let renamed = list
            .iter()
            .find(|kept| previous.as_deref() == Some(kept.name.as_str()) && kept.name != server.name)
            .map(|was| (was.name.clone(), server.name.clone(), was.header_secret.clone()));
        let list = put(list, server, previous.as_deref())?;
        set_servers(&self.data_dir, &list)?;
        if let Some((was, now, headers)) = renamed {
            move_secrets(&was, &now, &headers);
            crate::mcp_oauth::rename_sign_in(&self.data_dir, &was, &now).map_err(CoreError::Invalid)?;
        }
        self.announce(BusEvent::McpServers);
        Ok("saved")
    }

    pub(crate) fn mcp_server_remove(&mut self, name: &str) -> Result<&'static str, CoreError> {
        let (list, removed) = remove(servers(&self.data_dir), name)?;
        set_servers(&self.data_dir, &list)?;
        for header in &removed.header_secret {
            let _ = silt_os::set_secret(&secret_name(name, header), None);
        }
        // A server never signed in to has nothing to sign out of.
        let _ = self.mcp_sign_out(name);
        self.announce(BusEvent::McpServers);
        Ok("removed")
    }
}

/// `list` with `server` added, or in place of the one named `previous`.
fn put(mut list: Vec<McpServer>, server: McpServer, previous: Option<&str>) -> Result<Vec<McpServer>, CoreError> {
    let replacing = previous.and_then(|was| list.iter().position(|kept| kept.name == was));
    if list.iter().enumerate().any(|(at, kept)| kept.name == server.name && Some(at) != replacing) {
        return Err(CoreError::Invalid(format!("a server named {} is set up already", server.name)));
    }
    match replacing {
        Some(at) => list[at] = server,
        None => list.push(server),
    }
    Ok(list)
}

fn remove(mut list: Vec<McpServer>, name: &str) -> Result<(Vec<McpServer>, McpServer), CoreError> {
    let at = list.iter().position(|kept| kept.name == name).ok_or_else(|| CoreError::Invalid(format!("no MCP server {name}")))?;
    let removed = list.remove(at);
    Ok((list, removed))
}

/// Keeps a renamed server's header values under its new name.
fn move_secrets(was: &str, now: &str, headers: &[String]) {
    for header in headers {
        if let Ok(Some(value)) = silt_os::secret(&secret_name(was, header))
            && silt_os::set_secret(&secret_name(now, header), Some(&value)).is_ok()
        {
            let _ = silt_os::set_secret(&secret_name(was, header), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(name: &str) -> McpServer {
        McpServer { name: name.into(), url: Some(format!("https://{name}.example/mcp")), ..McpServer::default() }
    }

    async fn core(data: &std::path::Path) -> Core {
        let store = silt_store::Store::open(data).await.expect("opens");
        let (events, _inbox) = tokio::sync::mpsc::unbounded_channel();
        Core::load(store, silt_types::ActorId(1), data, events).await.expect("loads")
    }

    #[test]
    fn a_new_server_is_added_and_a_named_one_replaced_in_place() {
        let list = put(vec![server("linear")], server("elevenlabs"), None).expect("added");
        assert_eq!(list.iter().map(|kept| kept.name.as_str()).collect::<Vec<_>>(), ["linear", "elevenlabs"]);

        let changed = McpServer { workspaces: vec!["personal".into()], ..server("linear") };
        let list = put(list, changed.clone(), Some("linear")).expect("changed");
        assert_eq!(list[0], changed, "in its place");
        assert_eq!(list.len(), 2);

        let fresh = put(list.clone(), server("blender"), Some("blender")).expect("a path naming no server adds it");
        assert_eq!(fresh.len(), 3);
    }

    #[test]
    fn renaming_keeps_its_place_and_refuses_a_name_thats_taken() {
        let list = vec![server("linear"), server("elevenlabs")];
        let renamed = put(list.clone(), server("linear-work"), Some("linear")).expect("renamed");
        assert_eq!(renamed.iter().map(|kept| kept.name.as_str()).collect::<Vec<_>>(), ["linear-work", "elevenlabs"]);

        let taken = put(list.clone(), server("elevenlabs"), Some("linear")).expect_err("taken");
        assert!(taken.to_string().contains("set up already"), "{taken}");
        assert!(put(list, server("linear"), None).is_err(), "adding a name that's taken");
    }

    #[test]
    fn removing_takes_only_the_one_named() {
        let (list, removed) = remove(vec![server("linear"), server("elevenlabs")], "linear").expect("removed");
        assert_eq!((list, removed.name.as_str()), (vec![server("elevenlabs")], "linear"));
        assert!(remove(Vec::new(), "linear").is_err());
    }

    #[tokio::test]
    async fn settings_list_put_rename_and_remove_servers() {
        let dir = tempfile::tempdir().expect("dir");
        let mut core = core(dir.path()).await;
        core.mcp_server_put(server("linear"), Some("linear".into())).expect("added");
        core.mcp_server_put(server("elevenlabs"), Some("elevenlabs".into())).expect("added");
        let oauth = McpServer { oauth: Some(Default::default()), ..server("linear-work") };
        core.mcp_server_put(oauth, Some("linear".into())).expect("renamed");

        let listed = core.mcp_servers_list().expect("listed");
        let names: Vec<_> = listed.iter().map(|view| view.server.name.as_str()).collect();
        assert_eq!(names, ["linear-work", "elevenlabs"]);
        assert_eq!(listed[0].sign_in, crate::mcp_servers::ServerSignIn::Needed, "an OAuth server not yet signed in to");
        assert_eq!(listed[1].sign_in, crate::mcp_servers::ServerSignIn::NotNeeded);

        let bad = McpServer { name: "no target".into(), ..McpServer::default() };
        assert!(core.mcp_server_put(bad, None).is_err(), "checked as set_servers checks");

        core.mcp_server_remove("linear-work").expect("removed");
        assert_eq!(servers(dir.path()), [server("elevenlabs")]);
        assert!(core.mcp_server_remove("linear-work").is_err(), "gone");
    }
}
