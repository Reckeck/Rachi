//! The state file of the open transaction.

use std::path::{Path, PathBuf};

use rachi_agent::AgentError;
use rachi_host::Host;
use rachi_paths::SystemPaths;

use crate::state::{Condition, SCHEMA, TxState};

const STATE_FILE_MODE: u32 = 0o644;

/// Reads and writes the state file. The file is replaced as a whole, so a
/// reader and a machine that loses power see the old state or the new.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxStore {
    path: PathBuf,
}

impl TxStore {
    pub fn new(paths: &SystemPaths) -> Self {
        Self {
            path: paths.tx_state_file(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn unreadable(&self, cause: impl std::fmt::Display) -> AgentError {
        AgentError::internal(format!(
            "the transaction state file {} cannot be used: {cause}",
            self.path.display()
        ))
    }

    /// The open transaction, `None` when there is no file.
    pub fn load(&self, host: &mut dyn Host) -> Result<Option<TxState>, AgentError> {
        let Some(content) = host.read(&self.path).map_err(AgentError::internal)? else {
            return Ok(None);
        };
        let value: serde_json::Value =
            serde_json::from_slice(&content).map_err(|error| self.unreadable(error))?;
        match value.get("schema").and_then(serde_json::Value::as_u64) {
            Some(schema) if schema == u64::from(SCHEMA) => {}
            Some(schema) => {
                return Err(self.unreadable(format!(
                    "it is of schema {schema}, this program knows schema {SCHEMA}"
                )));
            }
            None => return Err(self.unreadable("it has no schema number")),
        }
        let state = serde_json::from_value(value).map_err(|error| self.unreadable(error))?;
        Ok(Some(state))
    }

    pub fn save(&self, host: &mut dyn Host, state: &TxState) -> Result<(), AgentError> {
        let mut content = serde_json::to_vec_pretty(state).map_err(AgentError::internal)?;
        content.push(b'\n');
        host.write_atomic(&self.path, &content, STATE_FILE_MODE)
            .map_err(AgentError::internal)
    }

    /// Removes the file: there is no transaction after it.
    pub fn clear(&self, host: &mut dyn Host) -> Result<(), AgentError> {
        host.remove(&self.path).map_err(AgentError::internal)
    }

    pub fn condition(&self, host: &mut dyn Host) -> Result<Condition, AgentError> {
        let Some(state) = self.load(host)? else {
            return Ok(Condition::None);
        };
        let boot_id = host.boot_id().map_err(AgentError::internal)?;
        if state.boot_id == boot_id {
            Ok(Condition::Open(state))
        } else {
            Ok(Condition::Stale(state))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rachi_host::FakeHost;
    use rachi_snap::{ConfigId, MemSnapshotFs, Meta, SnapKind, SnapshotFs, Timestamp};

    use super::*;
    use crate::state::{TxConfig, TxId, Who};

    fn store() -> TxStore {
        TxStore::new(&SystemPaths::new("/sysroot"))
    }

    fn state(boot_id: &str) -> TxState {
        let fs = MemSnapshotFs::new();
        let pre = fs
            .create(&ConfigId::root(), SnapKind::Pre, &Meta::new())
            .unwrap();
        let opened_at = "2026-12-10T04:32:29Z".parse::<Timestamp>().unwrap();
        TxState {
            schema: SCHEMA,
            id: TxId::generate(opened_at, 0x1a2b),
            who: Who::Agent,
            description: "switch the theme".to_owned(),
            opened_at,
            boot_id: boot_id.to_owned(),
            configs: vec![TxConfig {
                config: ConfigId::root(),
                pre,
                files: vec![PathBuf::from("/conf/theme.toml")],
            }],
        }
    }

    #[test]
    fn no_file_is_no_transaction() {
        let mut host = FakeHost::new();
        assert_eq!(store().load(&mut host).unwrap(), None);
        assert_eq!(store().condition(&mut host).unwrap(), Condition::None);
        store().clear(&mut host).unwrap();
    }

    #[test]
    fn a_saved_state_is_read_back_and_open_in_the_same_boot() {
        let mut host = FakeHost::new();
        let saved = state("boot-0001");
        store().save(&mut host, &saved).unwrap();
        assert_eq!(
            host.transcript(),
            [format!(
                "write: /sysroot/var/lib/rachi/tx/current.json mode 644, {} bytes",
                host.file(store().path()).unwrap().len()
            )]
        );
        assert_eq!(store().load(&mut host).unwrap(), Some(saved.clone()));
        assert_eq!(
            store().condition(&mut host).unwrap(),
            Condition::Open(saved)
        );
    }

    #[test]
    fn a_state_of_another_boot_is_stale() {
        let mut host = FakeHost::new();
        let saved = state("boot-0001");
        store().save(&mut host, &saved).unwrap();
        host.set_boot_id("boot-0002");
        assert_eq!(
            store().condition(&mut host).unwrap(),
            Condition::Stale(saved)
        );
    }

    #[test]
    fn clearing_removes_the_file() {
        let mut host = FakeHost::new();
        store().save(&mut host, &state("boot-0001")).unwrap();
        store().clear(&mut host).unwrap();
        assert_eq!(host.file(store().path()), None);
        assert_eq!(store().condition(&mut host).unwrap(), Condition::None);
    }

    #[test]
    fn a_broken_file_is_an_internal_error_that_names_the_file() {
        let broken = ["{ \"schema\": 1, \"id\": ", "", "{\"schema\": 1}", "[]"];
        for content in broken {
            let mut host = FakeHost::new().with_file(store().path(), content);
            let error = store().load(&mut host).unwrap_err();
            assert_eq!(error.id(), "internal.error", "{content}");
            assert_eq!(error.code().as_u8(), 1);
            let cause = error.details()["cause"].as_str().unwrap();
            assert!(
                cause.contains("/sysroot/var/lib/rachi/tx/current.json"),
                "{cause}"
            );
            assert!(store().condition(&mut host).is_err());
        }
    }

    #[test]
    fn a_file_of_a_newer_schema_is_not_guessed_at() {
        let mut newer = serde_json::to_value(state("boot-0001")).unwrap();
        newer["schema"] = 2.into();
        let mut host = FakeHost::new().with_file(store().path(), newer.to_string());
        let error = store().load(&mut host).unwrap_err();
        assert_eq!(error.id(), "internal.error");
        assert!(error.message().contains("schema 2"), "{}", error.message());
    }

    #[test]
    fn the_state_file_is_plain_json_an_agent_can_read() {
        let mut host = FakeHost::new();
        store().save(&mut host, &state("boot-0001")).unwrap();
        let written: serde_json::Value =
            serde_json::from_slice(&host.file(store().path()).unwrap()).unwrap();
        assert_eq!(
            written,
            serde_json::json!({
                "schema": 1,
                "id": "20261210-043229-1a2b",
                "who": "agent",
                "description": "switch the theme",
                "opened_at": "2026-12-10T04:32:29Z",
                "boot_id": "boot-0001",
                "configs": [{"config": "root", "pre": "root/1", "files": ["/conf/theme.toml"]}],
            })
        );
    }
}
