use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use openraft::error::{RPCError, RaftError, Unreachable};
use openraft::network::{RPCOption, RaftNetwork, RaftNetworkFactory};
use openraft::raft::{
    AppendEntriesRequest, AppendEntriesResponse, InstallSnapshotRequest, InstallSnapshotResponse,
    SnapshotResponse, VoteRequest, VoteResponse,
};
use openraft::{BasicNode, Snapshot, Vote};

use crate::TypeConfig;
use crate::proto::raft_service_client::RaftServiceClient;

/// Factory that creates gRPC network connections to peers.
pub struct EnigmaNetworkFactory {
    pub peers: Arc<Mutex<HashMap<u64, String>>>,
}

impl EnigmaNetworkFactory {
    pub fn new(peers: HashMap<u64, String>) -> Self {
        Self {
            peers: Arc::new(Mutex::new(peers)),
        }
    }

    pub fn add_peer(&self, id: u64, addr: String) {
        self.peers
            .lock()
            .expect("peers mutex poisoned")
            .insert(id, addr);
    }

    pub fn remove_peer(&self, id: u64) {
        self.peers.lock().expect("peers mutex poisoned").remove(&id);
    }
}

impl RaftNetworkFactory<TypeConfig> for EnigmaNetworkFactory {
    type Network = EnigmaNetwork;

    async fn new_client(&mut self, target: u64, _node: &BasicNode) -> Self::Network {
        let addr = {
            let peers = self.peers.lock().expect("peers mutex poisoned");
            peers.get(&target).cloned().unwrap_or_default()
        };
        EnigmaNetwork {
            target,
            addr,
            client: tokio::sync::Mutex::new(None),
        }
    }
}

/// A gRPC client to a single Raft peer, with cached connection.
pub struct EnigmaNetwork {
    #[allow(dead_code)]
    target: u64,
    addr: String,
    client: tokio::sync::Mutex<Option<RaftServiceClient<tonic::transport::Channel>>>,
}

impl EnigmaNetwork {
    #[allow(clippy::result_large_err)]
    async fn client(
        &self,
    ) -> Result<
        RaftServiceClient<tonic::transport::Channel>,
        RPCError<u64, BasicNode, RaftError<u64>>,
    > {
        let mut cached = self.client.lock().await;
        if let Some(client) = cached.as_ref() {
            return Ok(client.clone());
        }
        let endpoint = format!("http://{}", self.addr);
        let client = RaftServiceClient::connect(endpoint)
            .await
            .map_err(|e| RPCError::Unreachable(Unreachable::new(&e)))?;
        *cached = Some(client.clone());
        Ok(client)
    }
}

impl RaftNetwork<TypeConfig> for EnigmaNetwork {
    async fn append_entries(
        &mut self,
        rpc: AppendEntriesRequest<TypeConfig>,
        _option: RPCOption,
    ) -> Result<AppendEntriesResponse<u64>, RPCError<u64, BasicNode, RaftError<u64>>> {
        let data =
            serde_json::to_vec(&rpc).map_err(|e| RPCError::Unreachable(Unreachable::new(&e)))?;

        let mut client = self.client().await?;
        let resp = client
            .append_entries(crate::proto::AppendEntriesRequest { data })
            .await
            .map_err(|e| RPCError::Unreachable(Unreachable::new(&e)))?;

        let inner = resp.into_inner();
        serde_json::from_slice(&inner.data).map_err(|e| RPCError::Unreachable(Unreachable::new(&e)))
    }

    async fn install_snapshot(
        &mut self,
        _rpc: InstallSnapshotRequest<TypeConfig>,
        _option: RPCOption,
    ) -> Result<
        InstallSnapshotResponse<u64>,
        RPCError<u64, BasicNode, RaftError<u64, openraft::error::InstallSnapshotError>>,
    > {
        // openraft v0.9 uses full_snapshot() instead of this legacy method
        Err(RPCError::Unreachable(Unreachable::new(
            &std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Use full_snapshot() instead",
            ),
        )))
    }

    async fn vote(
        &mut self,
        rpc: VoteRequest<u64>,
        _option: RPCOption,
    ) -> Result<VoteResponse<u64>, RPCError<u64, BasicNode, RaftError<u64>>> {
        let data =
            serde_json::to_vec(&rpc).map_err(|e| RPCError::Unreachable(Unreachable::new(&e)))?;

        let mut client = self.client().await?;
        let resp = client
            .vote(crate::proto::VoteRequest { data })
            .await
            .map_err(|e| RPCError::Unreachable(Unreachable::new(&e)))?;

        let inner = resp.into_inner();
        serde_json::from_slice(&inner.data).map_err(|e| RPCError::Unreachable(Unreachable::new(&e)))
    }

    async fn full_snapshot(
        &mut self,
        vote: Vote<u64>,
        snapshot: Snapshot<TypeConfig>,
        _cancel: impl std::future::Future<Output = openraft::error::ReplicationClosed>
        + openraft::OptionalSend
        + 'static,
        _option: RPCOption,
    ) -> Result<
        SnapshotResponse<u64>,
        openraft::error::StreamingError<TypeConfig, openraft::error::Fatal<u64>>,
    > {
        // Serialize metadata (vote + snapshot meta) as JSON
        let meta_json = serde_json::to_vec(&(&vote, &snapshot.meta))
            .map_err(|e| openraft::error::StreamingError::Unreachable(Unreachable::new(&e)))?;

        let db_bytes = snapshot.snapshot.into_inner();

        // Build payload: [8 bytes meta_len LE][meta JSON][DB bytes]
        let meta_len = meta_json.len() as u64;
        let mut payload = Vec::with_capacity(8 + meta_json.len() + db_bytes.len());
        payload.extend_from_slice(&meta_len.to_le_bytes());
        payload.extend_from_slice(&meta_json);
        payload.extend_from_slice(&db_bytes);

        // Split into 1MB chunks for streaming
        let chunks: Vec<crate::proto::SnapshotChunk> = payload
            .chunks(1_048_576)
            .map(|c| crate::proto::SnapshotChunk { data: c.to_vec() })
            .collect();

        let mut client = self.client().await.map_err(|e| match e {
            RPCError::Unreachable(u) => openraft::error::StreamingError::Unreachable(u),
            _ => openraft::error::StreamingError::Unreachable(Unreachable::new(
                &std::io::Error::other(format!("{e}")),
            )),
        })?;

        let stream = futures::stream::iter(chunks);
        let resp = client
            .install_snapshot(stream)
            .await
            .map_err(|e| openraft::error::StreamingError::Unreachable(Unreachable::new(&e)))?;

        let data = resp.into_inner().data;
        serde_json::from_slice(&data)
            .map_err(|e| openraft::error::StreamingError::Unreachable(Unreachable::new(&e)))
    }
}
