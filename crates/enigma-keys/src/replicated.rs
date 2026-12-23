//! Multi-key-manager replication wrapper with read failover, configurable write
//! quorum, drift detection, and key synchronization.

use async_trait::async_trait;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use subtle::ConstantTimeEq;

use crate::provider::{KeyProvider, ManagedKey};

/// Policy controlling how many key managers must accept a newly created/rotated key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReplicationPolicy {
    /// Primary and every replica must succeed.
    #[default]
    All,
    /// Primary plus a strict majority of all configured backends must succeed.
    Quorum,
    /// Only primary must succeed; replica failures are logged and can be synced later.
    BestEffort,
}

impl ReplicationPolicy {
    pub fn from_config(value: Option<&str>) -> anyhow::Result<Self> {
        match value.unwrap_or("all").to_ascii_lowercase().as_str() {
            "all" => Ok(Self::All),
            "quorum" => Ok(Self::Quorum),
            "best_effort" | "best-effort" => Ok(Self::BestEffort),
            other => anyhow::bail!(
                "Invalid key_write_policy '{other}': expected 'all', 'quorum', or 'best_effort'"
            ),
        }
    }

    fn required_successes(&self, total: usize) -> usize {
        match self {
            Self::All => total,
            Self::Quorum => (total / 2) + 1,
            Self::BestEffort => 1,
        }
    }
}

/// Named key provider backend inside a replicated group.
pub struct NamedKeyProvider {
    pub name: String,
    pub provider: Box<dyn KeyProvider>,
}

/// Per-backend health and sync status report.
#[derive(Debug, Clone)]
pub struct ReplicaStatus {
    pub name: String,
    pub is_primary: bool,
    pub reachable: bool,
    pub key_count: usize,
    pub missing_key_ids: Vec<String>,
    pub error: Option<String>,
}

/// Result of a `sync_replicas()` run.
#[derive(Debug, Clone, Default)]
pub struct SyncReport {
    pub keys_replicated: usize,
    pub failures: Vec<String>,
    pub drift_errors: Vec<String>,
}

/// Wraps a primary `KeyProvider` and zero or more replica `KeyProvider`s.
pub struct ReplicatedKeyProvider {
    primary: NamedKeyProvider,
    replicas: Vec<NamedKeyProvider>,
    policy: ReplicationPolicy,
}

impl ReplicatedKeyProvider {
    pub fn new(
        primary: NamedKeyProvider,
        replicas: Vec<NamedKeyProvider>,
        policy: ReplicationPolicy,
    ) -> Self {
        Self {
            primary,
            replicas,
            policy,
        }
    }

    pub fn policy(&self) -> ReplicationPolicy {
        self.policy
    }

    fn total_backends(&self) -> usize {
        1 + self.replicas.len()
    }

    async fn replicate_key(&mut self, key: &ManagedKey) -> anyhow::Result<()> {
        let mut successes = 1usize; // primary already succeeded
        let mut errors = Vec::new();

        for replica in &mut self.replicas {
            match replica.provider.store_key(key).await {
                Ok(()) => successes += 1,
                Err(e) => {
                    tracing::warn!(replica = %replica.name, key_id = %key.id, "Failed to replicate key: {e}");
                    errors.push(format!("{}: {e}", replica.name));
                }
            }
        }

        let required = self.policy.required_successes(self.total_backends());
        if successes < required {
            anyhow::bail!(
                "Key replication policy {:?} not satisfied ({successes}/{} succeeded, need {required}): {}",
                self.policy,
                self.total_backends(),
                errors.join("; ")
            );
        }

        Ok(())
    }

    /// Inspect primary and replicas for reachability and missing keys.
    pub async fn status(&self) -> Vec<ReplicaStatus> {
        let mut statuses = Vec::with_capacity(self.total_backends());
        let mut all_ids = BTreeSet::new();
        let mut per_backend_ids: Vec<Option<BTreeSet<String>>> =
            Vec::with_capacity(self.total_backends());

        match self.primary.provider.list_key_ids().await {
            Ok(ids) => {
                let set: BTreeSet<String> = ids.into_iter().collect();
                all_ids.extend(set.iter().cloned());
                per_backend_ids.push(Some(set));
                statuses.push(ReplicaStatus {
                    name: self.primary.name.clone(),
                    is_primary: true,
                    reachable: true,
                    key_count: 0,
                    missing_key_ids: Vec::new(),
                    error: None,
                });
            }
            Err(e) => {
                per_backend_ids.push(None);
                statuses.push(ReplicaStatus {
                    name: self.primary.name.clone(),
                    is_primary: true,
                    reachable: false,
                    key_count: 0,
                    missing_key_ids: Vec::new(),
                    error: Some(e.to_string()),
                });
            }
        }

        for replica in &self.replicas {
            match replica.provider.list_key_ids().await {
                Ok(ids) => {
                    let set: BTreeSet<String> = ids.into_iter().collect();
                    all_ids.extend(set.iter().cloned());
                    per_backend_ids.push(Some(set));
                    statuses.push(ReplicaStatus {
                        name: replica.name.clone(),
                        is_primary: false,
                        reachable: true,
                        key_count: 0,
                        missing_key_ids: Vec::new(),
                        error: None,
                    });
                }
                Err(e) => {
                    per_backend_ids.push(None);
                    statuses.push(ReplicaStatus {
                        name: replica.name.clone(),
                        is_primary: false,
                        reachable: false,
                        key_count: 0,
                        missing_key_ids: Vec::new(),
                        error: Some(e.to_string()),
                    });
                }
            }
        }

        for (status, maybe_ids) in statuses.iter_mut().zip(per_backend_ids.into_iter()) {
            if let Some(set) = maybe_ids {
                status.key_count = set.len();
                status.missing_key_ids = all_ids.difference(&set).cloned().collect();
            }
        }

        statuses
    }

    /// Synchronize missing keys from primary to all replicas and verify key fingerprints.
    pub async fn sync_replicas(&mut self) -> anyhow::Result<SyncReport> {
        let mut report = SyncReport::default();
        let primary_ids = self.primary.provider.list_key_ids().await?;

        for key_id in primary_ids {
            let key = self.primary.provider.get_key_by_id(&key_id).await?;
            let primary_fp = key_fingerprint(&key.key);

            for replica in &mut self.replicas {
                match replica.provider.get_key_by_id(&key_id).await {
                    Ok(existing) => {
                        if !bool::from(existing.key.ct_eq(&key.key)) {
                            let replica_fp = key_fingerprint(&existing.key);
                            report.drift_errors.push(format!(
                                "Key drift on '{}' for '{key_id}': primary={primary_fp} replica={replica_fp}",
                                replica.name
                            ));
                        }
                    }
                    Err(_) => match replica.provider.store_key(&key).await {
                        Ok(()) => report.keys_replicated += 1,
                        Err(e) => report.failures.push(format!(
                            "Failed to backfill '{key_id}' on '{}': {e}",
                            replica.name
                        )),
                    },
                }
            }
        }

        Ok(report)
    }
}

/// Short SHA-256 fingerprint for safe logging without exposing key bytes.
pub fn key_fingerprint(key: &[u8; 32]) -> String {
    let digest = Sha256::digest(key);
    hex::encode(&digest[..8])
}

#[async_trait]
impl KeyProvider for ReplicatedKeyProvider {
    async fn get_current_key(&self) -> anyhow::Result<ManagedKey> {
        match self.primary.provider.get_current_key().await {
            Ok(key) => return Ok(key),
            Err(primary_err) => {
                tracing::warn!(
                    primary = %self.primary.name,
                    "Primary key provider failed ({primary_err}), trying replicas"
                );
                for replica in &self.replicas {
                    if let Ok(key) = replica.provider.get_current_key().await {
                        tracing::info!(replica = %replica.name, "Failover succeeded for current key");
                        return Ok(key);
                    }
                }
                Err(primary_err)
            }
        }
    }

    async fn get_key_by_id(&self, id: &str) -> anyhow::Result<ManagedKey> {
        match self.primary.provider.get_key_by_id(id).await {
            Ok(key) => return Ok(key),
            Err(primary_err) => {
                for replica in &self.replicas {
                    if let Ok(key) = replica.provider.get_key_by_id(id).await {
                        tracing::info!(replica = %replica.name, key_id = %id, "Failover succeeded for key");
                        return Ok(key);
                    }
                }
                Err(primary_err)
            }
        }
    }

    async fn create_key(&mut self) -> anyhow::Result<ManagedKey> {
        let key = self.primary.provider.create_key().await?;
        self.replicate_key(&key).await?;
        Ok(key)
    }

    async fn rotate_key(&mut self) -> anyhow::Result<ManagedKey> {
        let key = self.primary.provider.rotate_key().await?;
        self.replicate_key(&key).await?;
        Ok(key)
    }

    async fn store_key(&mut self, key: &ManagedKey) -> anyhow::Result<()> {
        self.primary.provider.store_key(key).await?;
        self.replicate_key(key).await?;
        Ok(())
    }

    async fn list_key_ids(&self) -> anyhow::Result<Vec<String>> {
        let mut ids = BTreeSet::new();
        if let Ok(primary_ids) = self.primary.provider.list_key_ids().await {
            ids.extend(primary_ids);
        }
        for replica in &self.replicas {
            if let Ok(replica_ids) = replica.provider.list_key_ids().await {
                ids.extend(replica_ids);
            }
        }
        Ok(ids.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct MockState {
        current: Option<String>,
        keys: HashMap<String, ManagedKey>,
        fail_reads: bool,
        fail_writes: bool,
        seq: u64,
    }

    #[derive(Clone, Default)]
    struct MockProvider(Arc<Mutex<MockState>>);

    impl MockProvider {
        fn state(&self) -> std::sync::MutexGuard<'_, MockState> {
            self.0.lock().unwrap()
        }
    }

    #[async_trait]
    impl KeyProvider for MockProvider {
        async fn get_current_key(&self) -> anyhow::Result<ManagedKey> {
            let s = self.state();
            if s.fail_reads {
                anyhow::bail!("mock read failure");
            }
            let id = s.current.clone().ok_or_else(|| anyhow::anyhow!("empty"))?;
            s.keys
                .get(&id)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("missing"))
        }

        async fn get_key_by_id(&self, id: &str) -> anyhow::Result<ManagedKey> {
            let s = self.state();
            if s.fail_reads {
                anyhow::bail!("mock read failure");
            }
            s.keys
                .get(id)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("not found"))
        }

        async fn create_key(&mut self) -> anyhow::Result<ManagedKey> {
            let mut s = self.state();
            if s.fail_writes {
                anyhow::bail!("mock write failure");
            }
            s.seq += 1;
            let id = format!("k{}", s.seq);
            let key = ManagedKey {
                id: id.clone(),
                key: [s.seq as u8; 32],
                created_at: "2026-12-24T00:00:00Z".to_string(),
            };
            s.current = Some(id.clone());
            s.keys.insert(id, key.clone());
            Ok(key)
        }

        async fn rotate_key(&mut self) -> anyhow::Result<ManagedKey> {
            self.create_key().await
        }

        async fn store_key(&mut self, key: &ManagedKey) -> anyhow::Result<()> {
            let mut s = self.state();
            if s.fail_writes {
                anyhow::bail!("mock write failure");
            }
            if let Some(existing) = s.keys.get(&key.id) {
                if existing.key != key.key {
                    anyhow::bail!("drift");
                }
                return Ok(());
            }
            s.current = Some(key.id.clone());
            s.keys.insert(key.id.clone(), key.clone());
            Ok(())
        }

        async fn list_key_ids(&self) -> anyhow::Result<Vec<String>> {
            let s = self.state();
            if s.fail_reads {
                anyhow::bail!("mock read failure");
            }
            Ok(s.keys.keys().cloned().collect())
        }
    }

    #[tokio::test]
    async fn replicates_on_create_and_fails_over_on_read() {
        let p = MockProvider::default();
        let r1 = MockProvider::default();
        let r2 = MockProvider::default();

        let mut repl = ReplicatedKeyProvider::new(
            NamedKeyProvider {
                name: "primary".into(),
                provider: Box::new(p.clone()),
            },
            vec![
                NamedKeyProvider {
                    name: "r1".into(),
                    provider: Box::new(r1.clone()),
                },
                NamedKeyProvider {
                    name: "r2".into(),
                    provider: Box::new(r2.clone()),
                },
            ],
            ReplicationPolicy::All,
        );

        let created = repl.create_key().await.unwrap();
        assert_eq!(
            r1.get_key_by_id(&created.id).await.unwrap().key,
            created.key
        );
        assert_eq!(
            r2.get_key_by_id(&created.id).await.unwrap().key,
            created.key
        );

        // Simulate primary outage -> failover to replica
        p.state().fail_reads = true;
        let fetched = repl.get_key_by_id(&created.id).await.unwrap();
        assert_eq!(fetched.key, created.key);
    }

    #[tokio::test]
    async fn quorum_allows_one_replica_failure_and_sync_backfills() {
        let p = MockProvider::default();
        let r1 = MockProvider::default();
        let r2 = MockProvider::default();
        r2.state().fail_writes = true;

        let mut repl = ReplicatedKeyProvider::new(
            NamedKeyProvider {
                name: "primary".into(),
                provider: Box::new(p.clone()),
            },
            vec![
                NamedKeyProvider {
                    name: "r1".into(),
                    provider: Box::new(r1.clone()),
                },
                NamedKeyProvider {
                    name: "r2".into(),
                    provider: Box::new(r2.clone()),
                },
            ],
            ReplicationPolicy::Quorum,
        );

        let k = repl.create_key().await.unwrap();
        assert!(r2.get_key_by_id(&k.id).await.is_err());

        // Replica comes back online -> sync backfills missing key
        r2.state().fail_writes = false;
        let report = repl.sync_replicas().await.unwrap();
        assert_eq!(report.keys_replicated, 1);
        assert!(report.failures.is_empty());
        assert!(report.drift_errors.is_empty());
        assert_eq!(r2.get_key_by_id(&k.id).await.unwrap().key, k.key);
    }

    #[tokio::test]
    async fn sync_detects_key_drift() {
        let p = MockProvider::default();
        let r1 = MockProvider::default();

        let mut repl = ReplicatedKeyProvider::new(
            NamedKeyProvider {
                name: "primary".into(),
                provider: Box::new(p.clone()),
            },
            vec![NamedKeyProvider {
                name: "r1".into(),
                provider: Box::new(r1.clone()),
            }],
            ReplicationPolicy::All,
        );

        let k = repl.create_key().await.unwrap();
        // Corrupt replica key bytes
        r1.state().keys.get_mut(&k.id).unwrap().key = [0xAA; 32];

        let report = repl.sync_replicas().await.unwrap();
        assert_eq!(report.drift_errors.len(), 1);
    }
}
