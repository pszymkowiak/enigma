// Mirrors the Rust DTOs in crates/enigma-gui/src/commands.rs.

export interface BackupInfo {
  id: string;
  source_path: string;
  status: string;
  total_files: number;
  total_bytes: number;
  total_chunks: number;
  dedup_chunks: number;
  created_at: string;
  completed_at: string | null;
}

export interface ProviderInfoDto {
  id: number;
  name: string;
  provider_type: string;
  bucket: string;
  region: string | null;
  weight: number;
}

export interface StatusInfo {
  latest: BackupInfo | null;
  providers: ProviderInfoDto[];
}

export interface ConfigView {
  config_path: string;
  db_path: string;
  key_provider: string;
  keyfile_path: string;
  chunk_strategy: string;
  distribution: string;
  compression_enabled: boolean;
  compression_level: number;
  replication_factor: number;
  providers: ProviderInfoDto[];
  raw_toml: string;
}

export interface BackupResult {
  backup_id: string;
  files: number;
  total_bytes: number;
  total_chunks: number;
  dedup_chunks: number;
}
